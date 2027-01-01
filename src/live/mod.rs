//! `meccha live`: a whole interactive session for a program that draws it
//! itself (docs/LIVE.md). One JSON object per line, both ways.
//!
//! It is the terminal's own session (`interactive::run_repl`) with other
//! hands and eyes: [`waiting`] is what was sent and waits to be done,
//! [`asks`] are the questions that are open, [`page`] is what commands say,
//! [`beside`] answers those that only look while a turn runs,
//! [`state`] tells how things stand, [`helper`] and [`job`] show the whole of
//! one helper and one background command to who looks at it. Standard input and output belong to this module alone (see
//! `meccha_sys::term::take_streams`), so nothing else that prints can get
//! between two lines.

pub(crate) mod asks;
pub(crate) mod beside;
pub(crate) mod command;
pub(crate) mod dictation;
pub(crate) mod events;
pub(crate) mod helper;
pub(crate) mod job;
pub(crate) mod page;
pub(crate) mod prompter;
pub(crate) mod state;
mod talk;
pub(crate) mod view;
pub(crate) mod waiting;
pub(crate) mod web;

use anyhow::{Context as _, Result};
use serde_json::{json, Value};
use std::fs::File;
use std::io::{BufRead as _, BufReader, Write as _};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

/// The version of the contract; it changes when an older app would misread
/// a line.
const PROTOCOL: u32 = 1;

/// Nothing has a width here: no line is broken or cut for one.
pub(crate) const COLUMNS: usize = 4000;

enum Out {
    Line(String),
    /// Everything before this is written.
    Written(Sender<()>),
}

static OUT: OnceLock<Sender<Out>> = OnceLock::new();
static INPUT: Mutex<Option<File>> = Mutex::new(None);
static CLOSED: AtomicBool = AtomicBool::new(false);
/// What was said before `ready`, which is the first line.
static EARLY: Mutex<Option<Vec<String>>> = Mutex::new(Some(Vec::new()));
static SESSION: Mutex<String> = Mutex::new(String::new());

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(|p| p.into_inner())
}

/// Is this process a live session?
pub(crate) fn on() -> bool {
    OUT.get().is_some()
}

/// The program that leads this session is gone.
pub(crate) fn closed() -> bool {
    CLOSED.load(Ordering::SeqCst)
}

/// Take standard input and output for the session. First thing of all.
pub(crate) fn begin() -> Result<()> {
    let (input, output) = meccha_sys::term::take_streams().context("a live session needs its standard input and output")?;
    let (tell, told) = channel();
    std::thread::Builder::new().name("live-out".into()).spawn(move || write_lines(output, told)).context("starting the live session")?;
    *lock(&INPUT) = Some(input);
    let _ = OUT.set(tell);
    Ok(())
}

fn write_lines(mut to: File, lines: Receiver<Out>) {
    let mut open = true;
    while let Ok(first) = lines.recv() {
        let (mut text, mut told, mut next) = (String::new(), Vec::new(), Some(first));
        while let Some(out) = next {
            match out {
                Out::Line(line) => {
                    text.push_str(&line);
                    text.push('\n');
                }
                Out::Written(tell) => told.push(tell),
            }
            next = (text.len() < 64 * 1024).then(|| lines.try_recv().ok()).flatten();
        }
        if open && !text.is_empty() && to.write_all(text.as_bytes()).is_err() {
            open = false;
            close();
        }
        for tell in told {
            let _ = tell.send(());
        }
    }
}

/// One line to the program.
pub(crate) fn emit(event: Value) {
    emit_ref(&event);
}

pub(crate) fn emit_ref(event: &Value) {
    let Some(out) = OUT.get() else { return };
    let line = event.to_string();
    let mut early = lock(&EARLY);
    match early.as_mut() {
        Some(kept) if event["type"] != "ready" => kept.push(line),
        _ => {
            let _ = out.send(Out::Line(line));
            for line in early.take().unwrap_or_default() {
                let _ = out.send(Out::Line(line));
            }
        }
    }
}

/// Something worth a line that belongs to no command: as the `notice` of
/// stream-json.
pub(crate) fn notice(text: &str) {
    let text = keys_as_commands(&crate::input::strip_terminal_sequences(text));
    let text = text.trim();
    if !text.is_empty() {
        emit(json!({"type": "system", "subtype": "status", "status": "notice", "message": text, "session_id": session()}));
    }
}

/// A key of the terminal has a command that does the same, or means nothing
/// here.
fn keys_as_commands(text: &str) -> String {
    [("ctrl+g", "/inbox"), (", full screen (ctrl+o)", ""), ("; ctrl+t does nothing again", "")].iter().fold(text.to_string(), |text, (key, instead)| text.replace(key, instead))
}

/// The session's id, as the events carry it.
pub(crate) fn session() -> String {
    lock(&SESSION).clone()
}

fn set_session(id: &str) {
    let mut session = lock(&SESSION);
    if *session != id {
        *session = id.to_string();
    }
}

/// Everything is there: say so, and hear what is wanted.
pub(crate) fn open(agent: &crate::agent::Agent) {
    state::watch(agent);
    emit(json!({"type": "ready", "protocol": PROTOCOL, "version": crate::config::VERSION, "session_id": agent.session_id}));
    state::start();
    let Some(input) = lock(&INPUT).take() else { return };
    let runtime = tokio::runtime::Handle::current();
    let started = std::thread::Builder::new().name("live-in".into()).spawn(move || {
        let _inside = runtime.enter();
        read_lines(input);
        close();
    });
    if started.is_err() {
        close();
    }
}

fn read_lines(input: File) {
    let mut input = BufReader::with_capacity(64 * 1024, input);
    let mut line = Vec::new();
    while !closed() {
        line.clear();
        match input.read_until(b'\n', &mut line) {
            Ok(n) if n > 0 => {
                // One line that goes wrong must not leave the session deaf.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| heard(&String::from_utf8_lossy(&line))));
            }
            _ => break,
        }
    }
}

/// An id as the program gave it: a text, or a number.
fn id_of(value: &Value) -> Option<String> {
    match value {
        Value::String(id) if !id.is_empty() => Some(id.clone()),
        Value::Number(id) => Some(id.to_string()),
        _ => None,
    }
}

fn heard(line: &str) {
    let line = line.trim_start_matches('\u{feff}').trim();
    if line.is_empty() {
        return;
    }
    let Ok(said) = serde_json::from_str::<Value>(line) else {
        // Not what it says: it may be a password.
        return notice("A line that is not JSON was ignored");
    };
    let id = id_of(&said["id"]);
    let text = |key: &str| said[key].as_str().unwrap_or("");
    let kind = text("type");
    // Whoever sends one of these is there.
    if matches!(kind, "user" | "unqueue" | "interrupt" | "answer" | "command" | "dictate" | "talk" | "typing" | "set" | "stop" | "tell" | "show_window" | "camera" | "unwatch") {
        crate::presence::note_key();
    }
    // What was being written is here now.
    if matches!(kind, "user" | "command") {
        crate::presence::types(false);
    }
    match kind {
        "user" => {
            let files: Vec<&str> = said["files"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let message = with_files(&crate::composer::paste::without_marks(text("text")), &files);
            if message.trim().is_empty() {
                return notice("A message without text or files was ignored");
            }
            // Written words interrupt it as well.
            crate::voice_mode::hush();
            waiting::message(id, message, text("when") == "next");
        }
        "unqueue" => waiting::take_back(id.as_deref().unwrap_or("")),
        "interrupt" => {
            // A turn that is stopped lets go of what it hears itself.
            if !turn_open() {
                crate::tools::listen::stop(&session());
                crate::tools::watch::stop(&session());
                crate::tools::record::stop(&session());
            }
            interrupt();
        }
        "answer" => asks::answer(id.as_deref().unwrap_or(""), &said),
        "command" => waiting::command(id, text("line").trim()),
        "dictate" => {
            if text("do") == "start" {
                crate::presence::types(true);
            }
            dictation::heard(id, &said)
        }
        "talk" => talk::heard(id, &said),
        "typing" => crate::presence::types(true),
        // Only their own click sends it: it is their yes for the session.
        "camera" => match said["on"].as_bool() {
            Some(on) => state::camera(on),
            None => notice("\"camera\" needs \"on\": true or false"),
        },
        "unwatch" => match said["id"].as_u64() {
            Some(id) => _ = crate::tools::watch::stop_one(&session(), id as usize),
            None => notice("\"unwatch\" needs the \"id\" of something in \"watching\""),
        },
        "set" => state::set(&said),
        "get" => state::get(said["id"].clone(), &said),
        "stop" => state::stop(text("task_id")),
        "tell" => helper::tell(said["id"].clone(), text("agent_id"), text("text")),
        "watch" => {
            let on = said["on"].as_bool().unwrap_or(true);
            match (text("agent_id"), text("task_id")) {
                ("", id) => state::watch_job(id, on),
                (id, _) => helper::watch(id, on),
            }
        }
        "show_window" => view::show_window(said["id"].clone(), &said["window"]),
        "presence" => {
            if let Some(focused) = said["focused"].as_bool() {
                crate::presence::set_focused(focused);
            }
        }
        _ => {}
    }
}

/// A message with the files that came with it, named as the terminal names
/// one that is dropped on it.
fn with_files(text: &str, files: &[&str]) -> String {
    let cwd = std::env::current_dir().unwrap_or_default();
    let mut message = text.trim_end().to_string();
    for (at, file) in files.iter().filter(|file| !file.trim().is_empty()).enumerate() {
        if !message.is_empty() {
            message.push(if at == 0 { '\n' } else { ' ' });
        }
        message.push_str(&crate::input::mention(std::path::Path::new(file), &cwd));
    }
    message
}

/// Esc: stop what runs. The session stays.
pub(crate) fn interrupt() {
    crate::voice_mode::hush();
    waiting::stop();
    if let Some(session) = crate::input::active_session() {
        session.request_interrupt();
    }
    asks::stop_the_turns();
}

/// Nobody leads this session any more: what runs stops, and it ends the way
/// a session ends.
pub(crate) fn close() {
    if CLOSED.swap(true, Ordering::SeqCst) {
        return;
    }
    // First of all the microphone.
    dictation::cancel();
    crate::voice_mode::stop();
    waiting::stop();
    if let Some(session) = crate::input::active_session() {
        session.request_interrupt();
    }
    asks::stop_all();
    waiting::wake();
    // Should something hang on the way out, nothing may stay behind.
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(10));
        crate::sessions::save_replies();
        crate::tools::shell::leave_for_good();
        crate::input::leave(0);
    });
}

/// Let what was said reach the program before this process ends.
pub(crate) fn finish() {
    let Some(out) = OUT.get() else { return };
    let (tell, told) = channel();
    if out.send(Out::Written(tell)).is_ok() {
        let _ = told.recv_timeout(Duration::from_secs(3));
    }
}

// ── What commands print ─────────────────────────────────────────────────

struct Running {
    id: Option<String>,
    ok: bool,
}

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);

/// A command runs, and what is printed is its output, until [`Command::end`].
pub(crate) struct Command {
    before: Option<Running>,
}

pub(crate) fn command_begins(id: Option<String>) -> Command {
    Command { before: lock(&RUNNING).replace(Running { id, ok: true }) }
}

impl Command {
    pub(crate) fn end(self) {
        let ended = std::mem::replace(&mut *lock(&RUNNING), self.before);
        if let Some(Running { id: Some(id), ok }) = ended {
            command_done(&id, ok);
        }
    }
}

pub(crate) fn command_done(id: &str, ok: bool) {
    emit(json!({"type": "output", "id": id, "markdown": "", "done": true, "ok": ok}));
}

/// The end of what the person's own command has printed so far.
pub(crate) fn command_prints(tail: &[String]) {
    if let Some(id) = lock(&RUNNING).as_ref().and_then(|running| running.id.clone()) {
        emit(json!({"type": "progress", "id": id, "tail": tail}));
    }
}

/// The command that runs did not do what was asked.
pub(crate) fn command_failed() {
    beside::failed();
}

/// Lines someone drew for a terminal: shown as they are. What says something
/// goes through [`page`].
pub(crate) fn print(text: &str) {
    if !crate::input::strip_terminal_sequences(text).trim().is_empty() {
        page::say(&page::code("", text));
    }
}

/// A text for the message box.
pub(crate) fn draft(text: &str) {
    emit(json!({"type": "draft", "text": crate::input::expand_pastes(text)}));
}

// ── Turns ───────────────────────────────────────────────────────────────

/// A turn was announced and its `result` is still to come.
static TURN: AtomicBool = AtomicBool::new(false);
/// The turn's `result` goes out or is out, and no other turn was announced.
/// Whoever reads it may answer before the turn is marked as over.
static RESULT: AtomicBool = AtomicBool::new(false);
static TURN_OVER: tokio::sync::Notify = tokio::sync::Notify::const_new();

pub(crate) fn turn_open() -> bool {
    TURN.load(Ordering::SeqCst)
}

/// A turn begins: for the message or command `id`, or by itself (`why`).
pub(crate) fn turn(id: Option<&str>, why: &str) {
    if TURN.swap(true, Ordering::SeqCst) {
        return;
    }
    RESULT.store(false, Ordering::SeqCst);
    let mut event = json!({"type": "turn", "id": id});
    if id.is_none() {
        event["why"] = json!(why);
    }
    emit(event);
}

/// The model is about to work. A message has announced its turn already; a
/// command, or Meccha itself, does it here.
pub(crate) fn turn_begins() {
    let id = lock(&RUNNING).as_ref().and_then(|running| running.id.clone());
    turn(id.as_deref(), "Meccha goes on with what was decided");
}

/// The turn has said its last word: a message that comes now is for the next.
pub(crate) fn result_said() -> bool {
    RESULT.load(Ordering::SeqCst)
}

/// Say the turn's `result`, which ends it.
pub(crate) fn say_result(result: &Value) {
    held_at("before");
    RESULT.store(true, Ordering::SeqCst);
    emit_ref(result);
    held_at("after");
    TURN.store(false, Ordering::SeqCst);
    TURN_OVER.notify_waiters();
}

/// A test that made the file `point` in `MECCHA_TEST_RESULT` holds the turn
/// there: the file is `point.held` until the test takes it away.
fn held_at(point: &str) {
    if !cfg!(debug_assertions) {
        return;
    }
    let Some(folder) = std::env::var_os("MECCHA_TEST_RESULT").map(std::path::PathBuf::from) else { return };
    let held = folder.join(format!("{point}.held"));
    if std::fs::rename(folder.join(point), &held).is_ok() {
        while held.exists() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Until the turn's `result` went out: everything of the turn is before it.
pub(crate) async fn turn_told() {
    let told = async {
        loop {
            let over = TURN_OVER.notified();
            tokio::pin!(over);
            over.as_mut().enable();
            if !turn_open() {
                return;
            }
            over.await;
        }
    };
    if tokio::time::timeout(Duration::from_secs(5), told).await.is_err() {
        end_turn("interrupted");
    }
}

/// Close a turn in which the model did nothing.
pub(crate) fn end_turn(subtype: &str) {
    if turn_open() {
        say_result(&serde_json::to_value(crate::agent::TurnResult::new(&session(), subtype, false)).unwrap_or_default());
    }
}
