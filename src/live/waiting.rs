//! What was sent to a live session and waits to be done, in the order it
//! came.
//!
//! The texts of messages that steer wait where the terminal's do (the
//! session's prompt, `composer.messages`), and commands in the queue of
//! `input`, so the turn that runs finds them as ever. Here are their ids,
//! and the messages that wait for the end of the turn.

use super::{closed, lock, state};
use serde_json::json;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

struct Item {
    /// When it came, counted.
    at: u64,
    id: Option<String>,
    text: String,
    /// Nothing ran as it came, or the turn had said its `result`: it is
    /// worded as a prompt, not as a remark.
    fresh: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Busy {
    Message,
    Line,
    /// Settings are taken over, which nobody would stop.
    Settings,
}

struct Waiting {
    count: u64,
    /// The messages of `composer.messages`.
    now: Vec<Item>,
    /// Those that wait for the end of the turn.
    next: Vec<Item>,
    /// The commands that wait.
    lines: Vec<Item>,
    busy: Option<Busy>,
    /// What runs has been told to stop.
    stop: bool,
    /// Told to stop when nothing ran yet: what had come by then, up to this
    /// count, is stopped as it begins.
    early: u64,
    /// The person stopped the turn: messages that waited then wait until
    /// they write again.
    held: bool,
    told: Vec<String>,
}

static WAITING: Mutex<Waiting> =
    Mutex::new(Waiting { count: 0, now: Vec::new(), next: Vec::new(), lines: Vec::new(), busy: None, stop: false, early: 0, held: false, told: Vec::new() });
static CHANGED: Condvar = Condvar::new();

/// What to do next.
pub(crate) enum Next {
    Message { text: String, fresh: bool },
    Line { id: Option<String>, line: String },
    Settings,
}

impl Waiting {
    fn item(&mut self, id: Option<String>, text: &str) -> Item {
        self.count += 1;
        Item { at: self.count, id, text: text.to_string(), fresh: self.busy.is_none() || (self.busy == Some(Busy::Message) && super::result_said()) }
    }

    /// Say what waits, when that changed.
    fn tell(&mut self, asked: bool) {
        let mut items: Vec<&Item> = self.now.iter().chain(&self.next).chain(&self.lines).collect();
        items.sort_by_key(|item| item.at);
        let ids: Vec<String> = items.into_iter().filter_map(|item| item.id.clone()).collect();
        if asked || ids != self.told {
            super::emit(json!({"type": "queue", "ids": ids}));
            self.told = ids;
        }
    }
}

/// The first of `items` with this text leaves them.
fn take(items: &mut Vec<Item>, text: &str) -> Option<Item> {
    let at = items.iter().position(|item| item.text == text)?;
    Some(items.remove(at))
}

pub(crate) fn wake() {
    drop(lock(&WAITING));
    CHANGED.notify_all();
}

/// A message came: into the turn that runs, or for a turn of its own.
pub(crate) fn message(id: Option<String>, text: String, after: bool) {
    {
        let mut waiting = lock(&WAITING);
        let item = waiting.item(id.clone(), &text);
        waiting.held = false;
        let reaches = !after && waiting.busy == Some(Busy::Message) && super::turn_open();
        if after && waiting.busy.is_some() {
            waiting.next.push(item);
        } else {
            waiting.now.push(item);
            if let (true, Some(id)) = (reaches, &id) {
                super::emit(json!({"type": "holding", "id": id}));
            }
            // With the lock held: whoever takes the text finds the id.
            crate::input::put_message(&text);
        }
        if waiting.busy.is_some() {
            waiting.tell(false);
        }
    }
    CHANGED.notify_all();
}

/// A command, a shell line or a lesson came. While a turn runs it goes the
/// way it goes in the terminal: some reach the turn at once. One that only
/// looks is answered beside it.
pub(crate) fn command(id: Option<String>, line: &str) {
    let done = |ok: bool| {
        if let Some(id) = &id {
            super::command_done(id, ok);
        }
    };
    if line.is_empty() {
        return done(true);
    }
    if crate::input::turn_running() {
        if crate::mission::quick_request(line).is_some() {
            message(id.clone(), line.to_string(), false);
            return done(true);
        }
        if crate::mission::live_command(line).is_some_and(|applied| applied.is_ok()) {
            return done(true);
        }
        if super::beside::answer(&id, line) {
            return;
        }
    }
    {
        let mut waiting = lock(&WAITING);
        let item = waiting.item(id, line);
        waiting.lines.push(item);
        crate::input::queue_command(line);
        if waiting.busy.is_some() {
            waiting.tell(false);
        }
    }
    CHANGED.notify_all();
}

/// Take back what waits.
pub(crate) fn take_back(id: &str) {
    let mut waiting = lock(&WAITING);
    let is = |item: &Item| item.id.as_deref() == Some(id);
    if let Some(at) = waiting.now.iter().position(is) {
        let item = waiting.now.remove(at);
        // Two with the same words: the one of this id, not the first.
        let place = waiting.now[..at].iter().filter(|other| other.text == item.text).count();
        if !crate::input::take_message(&item.text, place) {
            // The turn took it in at this moment; it says so itself.
            waiting.now.insert(at, item);
        }
    } else if let Some(at) = waiting.lines.iter().position(is) {
        let item = waiting.lines.remove(at);
        let place = waiting.lines[..at].iter().filter(|other| other.text == item.text).count();
        if crate::input::take_command(&item.text, place) {
            super::command_done(id, false);
        }
    } else {
        waiting.next.retain(|item| !is(item));
    }
    waiting.tell(true);
}

/// The turn that runs took these messages in.
pub(crate) fn taken_in(messages: &[String]) {
    if messages.is_empty() {
        return;
    }
    let mut waiting = lock(&WAITING);
    for text in messages {
        if let Some(Item { id: Some(id), .. }) = take(&mut waiting.now, text) {
            super::emit(json!({"type": "steered", "id": id}));
            lock(&STEERED).push(text.clone());
        }
    }
    waiting.tell(false);
}

/// Messages whose `steered` went out, until the turn repeats their words.
static STEERED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Whether `notice` is the turn repeating a message whose `steered` went out.
pub(crate) fn steered(notice: &str) -> bool {
    let Some(words) = notice.strip_prefix("Steer ▸ ") else { return false };
    let mut steered = lock(&STEERED);
    let at = steered.iter().position(|text| text.trim().ends_with(words.trim()));
    at.map(|at| steered.remove(at)).is_some()
}

/// The id a command that is about to run came with.
pub(crate) fn line_taken(line: &str) -> Option<String> {
    let mut waiting = lock(&WAITING);
    let id = take(&mut waiting.lines, line).and_then(|item| item.id);
    waiting.tell(false);
    id
}

/// What runs shall stop.
pub(crate) fn stop() {
    let mut waiting = lock(&WAITING);
    waiting.stop = waiting.busy.is_some();
    // Those an earlier stop holds wait for the person as before.
    if !waiting.held && matches!(waiting.busy, None | Some(Busy::Settings)) {
        waiting.early = waiting.count;
    }
    waiting.held |= waiting.busy == Some(Busy::Message) || super::turn_open();
}

/// Has what runs been told to stop, maybe before it could hear it?
pub(crate) fn stopped() -> bool {
    closed() || lock(&WAITING).stop
}

/// What came first of what waits. A message has its turn announced.
pub(crate) fn next() -> Option<Next> {
    if closed() {
        return None;
    }
    let mut waiting = lock(&WAITING);
    if state::set_waits() {
        waiting.busy = Some(Busy::Settings);
        return Some(Next::Settings);
    }
    const NEVER: u64 = u64::MAX;
    // One without an id came from Meccha itself, and goes first.
    let first = |items: &[Item], waits: Option<String>| waits.map_or(NEVER, |text| items.iter().find(|item| item.text == text).map_or(0, |item| item.at));
    let held = waiting.held;
    let now = if held { NEVER } else { first(&waiting.now, crate::input::first_message()) };
    let line = first(&waiting.lines, crate::input::queued_commands().into_iter().next());
    let next = if held { NEVER } else { waiting.next.first().map_or(NEVER, |item| item.at) };
    let earliest = now.min(line).min(next);
    if earliest == NEVER {
        return None;
    }
    let early = waiting.early;
    let stopped = |at: u64| (1..=early).contains(&at);
    waiting.stop = stopped(earliest);
    if earliest == line {
        waiting.busy = Some(Busy::Line);
        drop(waiting);
        let line = crate::input::take_first_command()?;
        return Some(Next::Line { id: line_taken(&line), line });
    }
    waiting.busy = Some(Busy::Message);
    let items: Vec<Item> = if earliest == next {
        vec![waiting.next.remove(0)]
    } else {
        // All that wait to be taken in are one prompt; what came after a stop
        // is none with what came before it.
        let texts = crate::input::take_messages();
        let items = texts.into_iter().map(|text| take(&mut waiting.now, &text).unwrap_or(Item { at: 0, id: None, text, fresh: false }));
        let (items, later): (Vec<Item>, Vec<Item>) = items.collect::<Vec<_>>().into_iter().partition(|item| !waiting.stop || stopped(item.at));
        for item in later {
            crate::input::put_message(&item.text);
            waiting.now.push(item);
        }
        items
    };
    let mut ids = items.iter().filter_map(|item| item.id.as_deref());
    super::turn(ids.next(), "A message was left");
    for id in ids {
        super::emit(json!({"type": "steered", "id": id}));
    }
    waiting.tell(false);
    let fresh = items.iter().all(|item| item.fresh);
    let texts: Vec<String> = items.into_iter().map(|item| item.text).collect();
    Some(Next::Message { text: texts.join("\n\n"), fresh })
}

/// Nothing runs: wait until there is something to do, or something to say.
/// False when the session is over.
pub(crate) fn wait() -> bool {
    let mut waiting = lock(&WAITING);
    waiting.busy = None;
    waiting.stop = false;
    let returns = crate::presence::returns();
    loop {
        if closed() {
            return false;
        }
        let messages = !waiting.held && (!waiting.next.is_empty() || crate::input::first_message().is_some());
        if messages || state::set_waits() || crate::input::queued_command_count() > 0 {
            return true;
        }
        if crate::presence::returns() != returns && crate::catchup::due_now() {
            return true;
        }
        waiting = CHANGED.wait_timeout(waiting, Duration::from_millis(500)).unwrap_or_else(|p| p.into_inner()).0;
    }
}
