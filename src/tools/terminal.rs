//! `Terminal`: PTY sessions for interactive programs (REPLs, TUIs, `git
//! rebase -i`, login prompts), with keyboard handover to the user.
//!
//! A reader thread per session feeds the PTY's output to a `vt100` screen;
//! tool calls send text and named keys, wait for the screen to settle or a
//! pattern to appear, and return the screen (only the rows that changed
//! since the agent last looked, when that is shorter). `handover` gives the
//! user's keyboard to the program in the TUI until they press Ctrl+] or the
//! program exits; what they type is never shown to the model.

use super::registry::Access;
use super::{ToolContext, ToolOutcome};
use crate::provider::ToolDef;
use futures_util::future::BoxFuture;
use meccha_sys::keyboard::Echo;
use portable_pty::{CommandBuilder, MasterPty, PtySize};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const IDLE_LIMIT: Duration = Duration::from_secs(30 * 60);
const LOG_CAP: usize = 8 << 20;
/// The end of the log `wait_for` looks through.
const LOOKED_AT: usize = 256 << 10;
const SHELLS: &[&str] = &["bash", "sh", "zsh", "fish", "dash", "ksh", "mksh", "tcsh", "csh", "nu", "pwsh", "powershell", "cmd", "cmd.exe"];

struct Session {
    id: String,
    owner: String,
    command: String,
    /// The program's name (`bash`, `python3`): typed lines in a shell are
    /// checked as shell commands.
    program: String,
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    child: Mutex<Box<dyn portable_pty::Child + Send + Sync>>,
    pid: Option<u32>,
    parser: Arc<Mutex<vt100::Parser>>,
    /// Output since the last `read` in log mode (raw).
    log: Arc<Mutex<Vec<u8>>>,
    /// Bumped by the reader thread on every chunk.
    generation: Arc<AtomicU64>,
    last_output: Arc<Mutex<Instant>>,
    exited: Arc<Mutex<Option<String>>>,
    eof: Arc<AtomicBool>,
    /// Rows as the agent last saw them.
    last_view: Mutex<Vec<String>>,
    /// What was typed since the last Enter (for checking a shell line).
    pending_line: Mutex<String>,
    last_used: Mutex<Instant>,
    size: Mutex<(u16, u16)>,
    /// What the person typed that nobody else is to see.
    unseen: Mutex<Vec<String>>,
    /// It runs in the OS sandbox: a line typed into one that does not is not
    /// held by it either.
    sandboxed: bool,
}

static SESSIONS: Mutex<Vec<Arc<Session>>> = Mutex::new(Vec::new());

fn find(id: &str) -> Option<Arc<Session>> {
    SESSIONS.lock().unwrap().iter().find(|s| s.id == id).cloned()
}

/// The terminals of a chat and what runs in them, the one used last first.
pub(super) fn of_chat(owner: &str) -> Vec<(String, String)> {
    let mut all: Vec<Arc<Session>> = SESSIONS.lock().unwrap().iter().filter(|s| s.owner == owner).cloned().collect();
    all.sort_by_key(|s| std::cmp::Reverse(*s.last_used.lock().unwrap()));
    all.iter().map(|s| (s.id.clone(), s.command.clone())).collect()
}

/// Looks at the screen of a terminal; `None`: there is no such one any more.
/// `read` gets how often something was put out by then, and what takes from a
/// text what the output keeps back.
pub(super) fn looked_at<T>(id: &str, read: impl FnOnce(&vt100::Screen, u64, &dyn Fn(&str) -> String) -> T) -> Option<T> {
    let session = find(id)?;
    let count = session.generation.load(Ordering::SeqCst);
    let parser = session.parser.lock().unwrap();
    Some(read(parser.screen(), count, &|text: &str| crate::security::redacted(without_unseen(&session, text.to_string()))))
}

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "Terminal",
        "Run an interactive program in a pseudo-terminal and drive it like a person at a keyboard: REPLs (python3, node, psql, sqlite3, gdb), TUIs (vim, htop, less), `git rebase -i`, installers and login prompts that Bash cannot answer. start runs `command` (a shell command line; omit it for a shell) and returns the screen once output settles or wait_for matches. write types `text` and/or presses `keys` (enter, tab, esc, backspace, up, down, left, right, home, end, pageup, pagedown, delete, f1-f12, ctrl+c, ctrl+d, alt+x, shift+tab, space), then returns the screen. paste sends text as a bracketed paste. read returns the screen (mode screen) or the output since the last log read (mode log, escapes stripped). Screens after the first show only the rows that changed. handover gives the user's keyboard to the program (for passwords, 2FA, choices that are theirs) until they press Ctrl+] or it exits; never ask for secrets in chat. take ends a handover. kill stops a session; list shows them. At most 4 sessions; idle ones end after 30 minutes. For one-shot commands use Bash.",
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["start", "write", "paste", "read", "handover", "take", "kill", "list"]},
                "id": {"type": "string", "description": "Session id from start (e.g. term_1)."},
                "command": {"type": "string", "description": "start: the command line to run (default: a shell)."},
                "cwd": {"type": "string", "description": "start: working directory (default: the workspace)."},
                "text": {"type": "string", "description": "write/paste: text to type. A newline in it presses Enter."},
                "keys": {"type": "array", "items": {"type": "string"}, "description": "write: named keys pressed after the text, e.g. [\"enter\"] or [\"ctrl+c\"]."},
                "wait_for": {"type": "string", "description": "A regex: return as soon as it matches the screen or new output (e.g. a prompt like `>>> $`)."},
                "wait_seconds": {"type": "integer", "minimum": 0, "description": "Longest wait for output to settle or wait_for (default 10)."},
                "settle_ms": {"type": "integer", "minimum": 50, "description": "Return once no output arrived for this long (default 300)."},
                "mode": {"type": "string", "enum": ["screen", "log"], "description": "read: the screen (default) or the output since the last log read."},
                "rows": {"type": "integer", "minimum": 5, "maximum": 200, "description": "start: screen rows (default 40)."},
                "cols": {"type": "integer", "minimum": 20, "maximum": 400, "description": "start: screen columns (default 120)."},
                "description": {"type": "string", "description": "What the session is for."}
            },
            "required": ["action"]
        }),
    )
}

fn str_of<'a>(input: &'a Value, key: &str) -> &'a str {
    input.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

fn keys_of(input: &Value) -> Vec<String> {
    input
        .get("keys")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|k| k.as_str().map(|s| s.trim().to_ascii_lowercase())).collect())
        .unwrap_or_default()
}

/// What a terminal without a command runs, as [`SHELLS`] names it.
fn default_shell() -> &'static str {
    match meccha_sys::shell::language() {
        meccha_sys::shell::Language::Bash => "bash",
        meccha_sys::shell::Language::PowerShell => "powershell",
    }
}

fn program_of(command: &str) -> String {
    let first = command.split_whitespace().find(|w| !w.contains('=')).unwrap_or("bash");
    let name = first.rsplit(['/', '\\']).next().unwrap_or(first).to_ascii_lowercase();
    name.strip_suffix(".exe").map(str::to_string).unwrap_or(name)
}

fn is_enter(key: &str) -> bool {
    matches!(key, "enter" | "return" | "\n" | "ctrl+m" | "ctrl+j")
}

/// What a call may do without asking (see `registry::Access`).
pub fn access(input: &Value) -> Access {
    match str_of(input, "action") {
        "start" => {
            let command = str_of(input, "command").trim();
            let command = if command.is_empty() { default_shell() } else { command };
            let command = crate::code::started_in(input.get("cwd").and_then(Value::as_str), command.to_string());
            let mut probe = json!({ "command": command });
            if let Some(flag) = input.get("sandbox") {
                probe["sandbox"] = flag.clone();
            }
            Access::Like("Bash".to_string(), probe)
        }
        "write" | "paste" => {
            let text = str_of(input, "text");
            let keys = keys_of(input);
            let submits = text.contains(['\n', '\r']) || keys.iter().any(|k| is_enter(k));
            let session = find(str_of(input, "id"));
            let shell = session.as_ref().map(|s| SHELLS.contains(&s.program.as_str())).unwrap_or(false);
            if text.is_empty() && !submits {
                return Access::ReadOnly; // navigation and control keys
            }
            if !shell {
                // Keystrokes into a program: under the session's terminal approval.
                return Access::Ask;
            }
            if !submits {
                return Access::ReadOnly; // typing at a shell prompt runs nothing yet
            }
            // The line the Enter submits, checked as the shell command it is.
            let pending = session.as_ref().map(|s| s.pending_line.lock().unwrap().clone()).unwrap_or_default();
            let mut lines: Vec<String> = Vec::new();
            let mut current = pending;
            for ch in text.chars() {
                if ch == '\n' || ch == '\r' {
                    lines.push(std::mem::take(&mut current));
                } else {
                    current.push(ch);
                }
            }
            if keys.iter().any(|k| is_enter(k)) {
                lines.push(current);
            }
            let command = lines.into_iter().filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join("\n");
            if command.trim().is_empty() {
                return Access::ReadOnly;
            }
            let mut probe = json!({ "command": command });
            if session.as_ref().is_some_and(|s| !s.sandboxed) {
                probe["sandbox"] = json!(false);
            }
            Access::Like("Bash".to_string(), probe)
        }
        _ => Access::ReadOnly,
    }
}

/// TaskStop on a terminal id.
pub fn stop(id: &str) -> Option<String> {
    let session = find(id)?;
    kill_session(&session);
    Some(format!("Stopped terminal session {id} ({}).", session.command))
}

fn kill_session(session: &Arc<Session>) {
    if let Some(pid) = session.pid {
        meccha_sys::proc::hang_up(pid as i32);
    }
    let _ = session.child.lock().unwrap().kill();
    SESSIONS.lock().unwrap().retain(|s| s.id != session.id);
}

/// Sessions of helpers that are done end after a while, in case they are
/// resumed. While its agent is there a session stays open, however long it
/// is left alone: a server or a debugger runs on unseen.
fn reap_idle() {
    let idle: Vec<Arc<Session>> = SESSIONS.lock().unwrap().iter().filter(|s| crate::agent::is_done(&s.owner) && s.last_used.lock().unwrap().elapsed() > IDLE_LIMIT).cloned().collect();
    for session in idle {
        kill_session(&session);
    }
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(run_unboxed(ctx, input))
}

async fn run_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    reap_idle();
    let action = str_of(input, "action");
    if action == "list" {
        return list(ctx);
    }
    if action == "start" {
        return start(ctx, input).await;
    }
    let id = str_of(input, "id");
    let Some(session) = find(id) else {
        return ToolOutcome::err(format!("No terminal session '{id}'. {}", known(ctx)));
    };
    *session.last_used.lock().unwrap() = Instant::now();
    match action {
        "write" | "paste" => write(ctx, &session, input, action == "paste").await,
        "read" => {
            if str_of(input, "mode") == "log" {
                let raw = std::mem::take(&mut *session.log.lock().unwrap());
                let text = without_unseen(&session, clean_log(&String::from_utf8_lossy(&raw)));
                let text = match text.trim().is_empty() {
                    true => "(no new output since the last log read)".to_string(),
                    false if raw.len() >= LOG_CAP => format!("[only the last {} MB: what came before was not kept; read the log more often or write it to a file]\n{text}", LOG_CAP >> 20),
                    false => text,
                };
                ToolOutcome::ok(format!("{}\n{text}", header(&session, None)))
            } else {
                let wait = input.get("wait_seconds").and_then(|v| v.as_u64()).unwrap_or(0);
                if wait > 0 || input.get("wait_for").is_some() {
                    let gen = session.generation.load(Ordering::SeqCst);
                    let note = wait_until(ctx, &session, input, gen, wait).await;
                    return ToolOutcome::ok(view(&session, note.as_deref(), true));
                }
                ToolOutcome::ok(view(&session, None, true))
            }
        }
        "kill" => {
            kill_session(&session);
            ToolOutcome::ok(format!("Killed terminal session {} ({}).", session.id, session.command))
        }
        "handover" => handover(ctx, session).await,
        "take" => ToolOutcome::ok(format!("{}\n(the terminal is with you; no handover is active)", view(&session, None, false))),
        other => ToolOutcome::err(format!("Unknown Terminal action '{other}'. Use start, write, paste, read, handover, take, kill or list.")),
    }
}

fn known(ctx: &ToolContext) -> String {
    let ids: Vec<String> = SESSIONS.lock().unwrap().iter().filter(|s| s.owner == ctx.session_id).map(|s| format!("{} ({})", s.id, s.command)).collect();
    if ids.is_empty() {
        "No terminal sessions are open; start one with action=start.".to_string()
    } else {
        format!("Open sessions: {}.", ids.join(", "))
    }
}

fn list(ctx: &ToolContext) -> ToolOutcome {
    let sessions: Vec<Arc<Session>> = SESSIONS.lock().unwrap().iter().filter(|s| s.owner == ctx.session_id).cloned().collect();
    if sessions.is_empty() {
        return ToolOutcome::ok("No terminal sessions.");
    }
    let lines: Vec<String> = sessions.iter().map(|s| format!("- {} [{}] {}", s.id, status(s), s.command)).collect();
    ToolOutcome::ok(format!("Terminal sessions:\n{}", lines.join("\n")))
}

fn status(session: &Session) -> String {
    if let Some(done) = session.exited.lock().unwrap().clone() {
        return done;
    }
    match session.child.lock().unwrap().try_wait() {
        Ok(Some(st)) => {
            let text = if st.success() { "exited 0".to_string() } else { format!("exited {}", st.exit_code()) };
            *session.exited.lock().unwrap() = Some(text.clone());
            text
        }
        _ => "running".to_string(),
    }
}

/// Whether the program is at its end. Its output need not say so: Windows
/// keeps a console open after its program, and so does a job it left behind.
fn over(session: &Session) -> bool {
    session.eof.load(Ordering::SeqCst) || (status(session) != "running" && session.last_output.lock().unwrap().elapsed() >= Duration::from_millis(200))
}

async fn start(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let open = SESSIONS.lock().unwrap().iter().filter(|s| s.owner == ctx.session_id).count();
    if let Err(why) = super::room_for_one_more(open) {
        return ToolOutcome::err(format!("{why}; kill a terminal first. {}", known(ctx)));
    }
    let command = str_of(input, "command").trim().to_string();
    let rows = input.get("rows").and_then(|v| v.as_u64()).unwrap_or(40).clamp(5, 200) as u16;
    let cols = input.get("cols").and_then(|v| v.as_u64()).unwrap_or(120).clamp(20, 400) as u16;
    let cwd = match str_of(input, "cwd") {
        "" => ctx.cwd.clone(),
        raw => super::resolve(ctx, raw),
    };
    let argv = if command.is_empty() { meccha_sys::shell::interactive() } else { meccha_sys::shell::run(&command) };
    let (wrapped, before) = super::sandbox::wrap_for(ctx, &argv, input, super::sandbox::Tty::Yes);
    let system = portable_pty::native_pty_system();
    let pair = match system.openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }) {
        Ok(p) => p,
        Err(err) => return ToolOutcome::err(format!("Could not open a pseudo-terminal: {err:#}")),
    };
    let mut builder = CommandBuilder::new(&wrapped.program);
    builder.args(&wrapped.args);
    builder.cwd(&cwd);
    builder.env("TERM", "xterm-256color");
    builder.env("MECCHA", "1");
    builder.env("MECCHA_SESSION_ID", &ctx.session_id);
    let (name, may) = crate::security::daemon_guard::rights(&ctx.session_id, ctx.permissions.current_mode());
    builder.env(name, may);
    for (k, v) in super::stops::env(ctx, &command) {
        builder.env(k, v);
    }
    for (k, v) in &wrapped.env {
        builder.env(k, v);
    }
    let child = match pair.slave.spawn_command(builder) {
        Ok(c) => c,
        Err(err) => return ToolOutcome::err(format!("Could not start `{}` in a terminal: {err:#}", if command.is_empty() { default_shell() } else { &command })),
    };
    drop(pair.slave);
    let pid = child.process_id();
    #[cfg(windows)]
    if let Some(pid) = pid {
        meccha_sys::proc::group_from(pid as i32);
    }
    let reader = match pair.master.try_clone_reader() {
        Ok(r) => r,
        Err(err) => return ToolOutcome::err(format!("Could not read the terminal: {err:#}")),
    };
    let writer = match pair.master.take_writer() {
        Ok(w) => w,
        Err(err) => return ToolOutcome::err(format!("Could not write to the terminal: {err:#}")),
    };
    let (Some(r), Some(c)) = (std::num::NonZeroU16::new(rows), std::num::NonZeroU16::new(cols)) else {
        return ToolOutcome::err("bad terminal size");
    };
    let shown = if command.is_empty() { default_shell().to_string() } else { command.clone() };
    let session = Arc::new(Session {
        id: super::registry::next_id("term"),
        owner: ctx.session_id.clone(),
        command: shown.clone(),
        program: if command.is_empty() { default_shell().into() } else { program_of(&command) },
        master: Mutex::new(pair.master),
        writer: Arc::new(Mutex::new(writer)),
        child: Mutex::new(child),
        pid,
        parser: Arc::new(Mutex::new(vt100::Parser::new(r, c, 2_000))),
        log: Arc::new(Mutex::new(Vec::new())),
        generation: Arc::new(AtomicU64::new(0)),
        last_output: Arc::new(Mutex::new(Instant::now())),
        exited: Arc::new(Mutex::new(None)),
        eof: Arc::new(AtomicBool::new(false)),
        last_view: Mutex::new(Vec::new()),
        pending_line: Mutex::new(String::new()),
        last_used: Mutex::new(Instant::now()),
        size: Mutex::new((rows, cols)),
        unseen: Mutex::new(Vec::new()),
        sandboxed: wrapped.label.is_some(),
    });
    spawn_reader(&session, reader, before);
    SESSIONS.lock().unwrap().push(session.clone());
    let note = wait_until(ctx, &session, input, 0, input.get("wait_seconds").and_then(|v| v.as_u64()).unwrap_or(10)).await;
    let mut out = format!("Started terminal session {} running `{shown}`", session.id);
    if let Some(label) = &wrapped.label {
        out.push_str(&format!(" [sandbox: {label}]"));
    }
    out.push('\n');
    out.push_str(&view(&session, note.as_deref(), true));
    ToolOutcome::ok(out)
}

fn spawn_reader(session: &Arc<Session>, mut reader: Box<dyn Read + Send>, before: Option<super::sandbox::held::Before>) {
    let parser = session.parser.clone();
    let log = session.log.clone();
    let generation = session.generation.clone();
    let last_output = session.last_output.clone();
    let eof = session.eof.clone();
    let writer = session.writer.clone();
    std::thread::Builder::new()
        .name(format!("meccha-{}", session.id))
        .spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            loop {
                let n = match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                let chunk = &buf[..n];
                let replies = {
                    let mut p = parser.lock().unwrap();
                    p.process(chunk);
                    terminal_replies(chunk, p.screen())
                };
                if !replies.is_empty() {
                    let mut w = writer.lock().unwrap();
                    let _ = w.write_all(replies.as_bytes());
                    let _ = w.flush();
                }
                {
                    let mut l = log.lock().unwrap();
                    l.extend_from_slice(chunk);
                    if l.len() > LOG_CAP {
                        let cut = l.len() - LOG_CAP;
                        l.drain(..cut);
                    }
                }
                *last_output.lock().unwrap() = Instant::now();
                generation.fetch_add(1, Ordering::SeqCst);
            }
            if let Some(note) = before.and_then(|before| before.after()) {
                let note = format!("\r\n{note}\r\n");
                parser.lock().unwrap().process(note.as_bytes());
                log.lock().unwrap().extend_from_slice(note.as_bytes());
            }
            eof.store(true, Ordering::SeqCst);
            generation.fetch_add(1, Ordering::SeqCst);
        })
        .ok();
}

/// Answers to queries a program sends and waits for (cursor position,
/// device attributes), as a real terminal would give.
fn terminal_replies(chunk: &[u8], screen: &vt100::Screen) -> String {
    let mut out = String::new();
    let find = |needle: &[u8]| chunk.windows(needle.len()).any(|w| w == needle);
    if find(b"\x1b[6n") {
        let (row, col) = screen.cursor_position();
        out.push_str(&format!("\x1b[{};{}R", row + 1, col + 1));
    }
    if find(b"\x1b[c") || find(b"\x1b[0c") {
        out.push_str("\x1b[?1;2c");
    }
    if find(b"\x1b[>c") || find(b"\x1b[>0c") {
        out.push_str("\x1b[>0;276;0c");
    }
    out
}

/// Bytes for one named key.
pub fn encode_key(key: &str, app_cursor: bool) -> Option<Vec<u8>> {
    let key = key.trim().to_ascii_lowercase();
    let arrow = |c: char| if app_cursor { format!("\x1bO{c}") } else { format!("\x1b[{c}") };
    let s: String = match key.as_str() {
        "enter" | "return" => "\r".into(),
        "tab" => "\t".into(),
        "shift+tab" | "backtab" => "\x1b[Z".into(),
        "backspace" | "bs" => "\x7f".into(),
        "esc" | "escape" => "\x1b".into(),
        "space" => " ".into(),
        "up" => arrow('A'),
        "down" => arrow('B'),
        "right" => arrow('C'),
        "left" => arrow('D'),
        "home" => if app_cursor { "\x1bOH".into() } else { "\x1b[H".into() },
        "end" => if app_cursor { "\x1bOF".into() } else { "\x1b[F".into() },
        "pageup" | "pgup" => "\x1b[5~".into(),
        "pagedown" | "pgdn" => "\x1b[6~".into(),
        "delete" | "del" => "\x1b[3~".into(),
        "insert" | "ins" => "\x1b[2~".into(),
        "f1" => "\x1bOP".into(),
        "f2" => "\x1bOQ".into(),
        "f3" => "\x1bOR".into(),
        "f4" => "\x1bOS".into(),
        "f5" => "\x1b[15~".into(),
        "f6" => "\x1b[17~".into(),
        "f7" => "\x1b[18~".into(),
        "f8" => "\x1b[19~".into(),
        "f9" => "\x1b[20~".into(),
        "f10" => "\x1b[21~".into(),
        "f11" => "\x1b[23~".into(),
        "f12" => "\x1b[24~".into(),
        other => {
            if let Some(rest) = other.strip_prefix("ctrl+").or_else(|| other.strip_prefix("c-")).or_else(|| other.strip_prefix("^")) {
                let c = rest.chars().next()?;
                if rest.chars().count() != 1 {
                    return if rest == "space" { Some(vec![0]) } else { None };
                }
                return match c {
                    'a'..='z' => Some(vec![c as u8 - b'a' + 1]),
                    '@' | ' ' | '2' => Some(vec![0]),
                    '[' | '3' => Some(vec![0x1b]),
                    '\\' | '4' => Some(vec![0x1c]),
                    ']' | '5' => Some(vec![0x1d]),
                    '^' | '6' => Some(vec![0x1e]),
                    '_' | '/' | '7' => Some(vec![0x1f]),
                    '?' | '8' => Some(vec![0x7f]),
                    _ => None,
                };
            }
            if let Some(rest) = other.strip_prefix("alt+").or_else(|| other.strip_prefix("m-")).or_else(|| other.strip_prefix("meta+")) {
                let inner = if rest.chars().count() == 1 { rest.as_bytes().to_vec() } else { encode_key(rest, app_cursor)? };
                let mut out = vec![0x1b];
                out.extend(inner);
                return Some(out);
            }
            if other.chars().count() == 1 {
                other.to_string()
            } else {
                return None;
            }
        }
    };
    Some(s.into_bytes())
}

fn send(session: &Session, bytes: &[u8]) -> std::io::Result<()> {
    let mut w = session.writer.lock().unwrap();
    w.write_all(bytes)?;
    w.flush()
}

async fn write(ctx: &ToolContext, session: &Arc<Session>, input: &Value, paste: bool) -> ToolOutcome {
    if over(session) {
        return ToolOutcome::err(format!("{}\nThe program has exited; start a new session.", view(session, None, true)));
    }
    let text = str_of(input, "text");
    let keys = keys_of(input);
    let (app_cursor, bracketed) = {
        let p = session.parser.lock().unwrap();
        (p.screen().application_cursor(), p.screen().bracketed_paste())
    };
    let mut bytes: Vec<u8> = Vec::new();
    if !text.is_empty() {
        if paste && bracketed {
            bytes.extend_from_slice(b"\x1b[200~");
            bytes.extend_from_slice(text.as_bytes());
            bytes.extend_from_slice(b"\x1b[201~");
        } else {
            // A newline typed is Enter (CR), as a keyboard sends it.
            bytes.extend(text.replace("\r\n", "\r").replace('\n', "\r").into_bytes());
        }
    }
    let mut unknown = Vec::new();
    for key in &keys {
        match encode_key(key, app_cursor) {
            Some(b) => bytes.extend(b),
            None => unknown.push(key.clone()),
        }
    }
    if !unknown.is_empty() {
        return ToolOutcome::err(format!(
            "Unknown key name(s): {}. Use enter, tab, esc, backspace, up, down, left, right, home, end, pageup, pagedown, delete, f1-f12, space, ctrl+<letter>, alt+<key>, shift+tab.",
            unknown.join(", ")
        ));
    }
    // Track the line being typed, for checking what Enter submits.
    {
        let mut pending = session.pending_line.lock().unwrap();
        for ch in text.chars() {
            if ch == '\n' || ch == '\r' {
                pending.clear();
            } else {
                pending.push(ch);
            }
        }
        for key in &keys {
            match key.as_str() {
                k if is_enter(k) => pending.clear(),
                "backspace" | "bs" => {
                    pending.pop();
                }
                "ctrl+c" | "ctrl+u" => pending.clear(),
                _ => {}
            }
        }
    }
    super::record::types(&ctx.session_id, &session.id);
    let before = session.generation.load(Ordering::SeqCst);
    if let Err(err) = send(session, &bytes) {
        return ToolOutcome::err(format!("Could not write to {}: {err}", session.id));
    }
    let wait = input.get("wait_seconds").and_then(|v| v.as_u64()).unwrap_or(10);
    let note = wait_until(ctx, session, input, before, wait).await;
    ToolOutcome::ok(view(session, note.as_deref(), true))
}

/// Wait for `wait_for`, for output to settle after `since`, for the program
/// to exit, or for `wait_secs`. Returns a note about how the wait ended.
async fn wait_until(ctx: &ToolContext, session: &Arc<Session>, input: &Value, since: u64, wait_secs: u64) -> Option<String> {
    let pattern = str_of(input, "wait_for");
    let regex = if pattern.is_empty() {
        None
    } else {
        match regex::Regex::new(&format!("(?m){pattern}")) {
            Ok(re) => Some(re),
            Err(err) => return Some(format!("wait_for is not a valid regex ({err}); returned at once")),
        }
    };
    let settle = Duration::from_millis(input.get("settle_ms").and_then(|v| v.as_u64()).unwrap_or(300).clamp(50, 600_000));
    let deadline = Instant::now() + Duration::from_secs(wait_secs.min(super::LONGEST_WAIT));
    let started = Instant::now();
    loop {
        if let Some(re) = &regex {
            let screen = screen_text(session);
            let log = {
                let log = session.log.lock().unwrap();
                String::from_utf8_lossy(&log[log.len().saturating_sub(LOOKED_AT)..]).to_string()
            };
            if re.is_match(&screen) || re.is_match(&clean_log(&log)) {
                return Some(format!("wait_for matched /{pattern}/"));
            }
        }
        if over(session) {
            return Some("the program exited".to_string());
        }
        let gen = session.generation.load(Ordering::SeqCst);
        let quiet = session.last_output.lock().unwrap().elapsed();
        if regex.is_none() && started.elapsed() >= settle && quiet >= settle && (gen != since || started.elapsed() >= settle * 2) {
            return None;
        }
        if crate::agent::person_waits(ctx) {
            return Some("the person wrote to you; the program goes on".to_string());
        }
        if crate::agent::others_wait(ctx) {
            return Some("an agent you work with wrote to you or is done, and that follows; the program goes on".to_string());
        }
        if Instant::now() >= deadline {
            return Some(match &regex {
                Some(_) => format!("timed out after {wait_secs}s waiting for /{pattern}/"),
                None => format!("still printing after {wait_secs}s"),
            });
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn screen_rows(session: &Session) -> Vec<String> {
    let p = session.parser.lock().unwrap();
    let (_, cols) = p.screen().size();
    p.screen().rows(0, cols.get()).map(|r| without_unseen(session, r.trim_end().to_string())).collect()
}

/// `text` without the passwords that were typed here, should the program
/// have shown one.
fn without_unseen(session: &Session, mut text: String) -> String {
    for typed in session.unseen.lock().unwrap().iter() {
        text = text.replace(typed.as_str(), "••••");
    }
    text
}

fn screen_text(session: &Session) -> String {
    screen_rows(session).join("\n")
}

fn header(session: &Session, note: Option<&str>) -> String {
    let (rows, cols) = *session.size.lock().unwrap();
    let (crow, ccol) = session.parser.lock().unwrap().screen().cursor_position();
    let mut head = format!("[{} · {} · {rows}x{cols} · cursor {}:{}", session.id, status(session), crow + 1, ccol + 1);
    if let Some(note) = note {
        head.push_str(&format!(" · {note}"));
    }
    head.push(']');
    head
}

/// The screen for the model: whole, or only the changed rows when that is
/// shorter, then remembered as the agent's view.
fn view(session: &Session, note: Option<&str>, diff: bool) -> String {
    let rows = screen_rows(session);
    let mut last = session.last_view.lock().unwrap();
    let changed: Vec<usize> = (0..rows.len()).filter(|&i| last.get(i) != Some(&rows[i])).collect();
    let head = header(session, note);
    let body = if diff && !last.is_empty() && changed.is_empty() {
        format!("{head}\n(screen unchanged)")
    } else if diff && !last.is_empty() && changed.len() * 2 < rows.len() {
        let lines: Vec<String> = changed.iter().map(|&i| format!("{:>3}│{}", i + 1, rows[i])).collect();
        format!("{head} {} row{} changed:\n{}", changed.len(), if changed.len() == 1 { "" } else { "s" }, lines.join("\n"))
    } else {
        let end = rows.iter().rposition(|r| !r.is_empty()).map(|i| i + 1).unwrap_or(0);
        let shown = rows[..end].join("\n");
        format!("{head}\n{}", if shown.is_empty() { "(blank screen)".to_string() } else { shown })
    };
    *last = rows;
    body
}

/// Terminal output as plain text: escape sequences removed, carriage
/// returns resolved (a progress bar keeps only its last state).
pub fn clean_log(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    let mut line = String::new();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                Some('[') => {
                    for n in chars.by_ref() {
                        if ('@'..='~').contains(&n) {
                            break;
                        }
                    }
                }
                Some(']') | Some('P') | Some('_') | Some('^') | Some('X') => {
                    while let Some(n) = chars.next() {
                        if n == '\x07' {
                            break;
                        }
                        if n == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some('(') | Some(')') | Some('#') => {
                    chars.next();
                }
                _ => {}
            },
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    continue;
                }
                line.clear();
            }
            '\n' => {
                out.push_str(&line);
                out.push('\n');
                line.clear();
            }
            '\x08' => {
                line.pop();
            }
            c if (c as u32) < 0x20 && c != '\t' => {}
            c => line.push(c),
        }
    }
    out.push_str(&line);
    out
}

// ───────────────────────────── Handover ─────────────────────────────

async fn handover(ctx: &ToolContext, session: Arc<Session>) -> ToolOutcome {
    use std::io::IsTerminal;
    if ctx.permissions.nothing_waits() {
        ctx.state.account.left("A program in a terminal waits for your keyboard", "only you can type there what it asks for");
        return ToolOutcome::err(format!("{} {}", crate::account::UNASKED, crate::account::LEFT));
    }
    if ctx.interactive && crate::live::on() {
        return type_for_them(ctx, session).await;
    }
    if !ctx.interactive || !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
        return ToolOutcome::err(
            "handover needs a person at an interactive terminal, and this session has none. Do not ask for passwords or secrets in chat. Use AskUserQuestion for decisions, or stop and tell the user which command to run themselves.",
        );
    }
    if let Some(tx) = &ctx.event_tx {
        crate::dictate::wait_until_finished();
        let _ = tx.send(crate::agent::AgentEvent::PromptActive(true));
    }
    let color = true;
    let s = session.clone();
    let ended = tokio::task::spawn_blocking(move || handover_ui(&s, color)).await.unwrap_or_else(|e| Err(e.to_string()));
    if let Some(tx) = &ctx.event_tx {
        let _ = tx.send(crate::agent::AgentEvent::PromptActive(false));
    }
    session.pending_line.lock().unwrap().clear();
    match ended {
        Ok(how) => {
            session.last_view.lock().unwrap().clear();
            ToolOutcome::ok(format!("{how} Their keystrokes were not recorded; the program's screen now:\n{}", view(&session, None, false)))
        }
        Err(err) => ToolOutcome::err(format!("Could not hand the terminal over: {err}")),
    }
}

/// The line the program stopped in: what it asks.
fn asked_in(session: &Session) -> String {
    let row = usize::from(session.parser.lock().unwrap().screen().cursor_position().0);
    screen_rows(session).get(row).map(|r| r.trim().to_string()).unwrap_or_default()
}

/// Whether the session's program shows what is typed.
fn echo(session: &Session) -> Echo {
    #[cfg(unix)]
    let echo = session.master.lock().unwrap().as_raw_fd().map(meccha_sys::keyboard::echo);
    #[cfg(windows)]
    let echo = session.pid.map(|pid| meccha_sys::keyboard::look(pid).echo);
    echo.unwrap_or(Echo::Unsure)
}

/// Whether a line typed for a program is to be hidden while it is typed: also
/// when nobody can tell.
pub(crate) fn hidden(echo: Echo, prompt: &str) -> bool {
    echo != Echo::On || names_secret(prompt)
}

/// `text`, typed where it was hidden, stays between the person and the
/// program. True when it is a secret for sure, so that it is struck out
/// wherever the program shows it.
pub(crate) fn keep_secret(text: &str, echo: Echo, prompt: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    crate::security::secrets::register("TYPED_SECRET", text, "typed for a program");
    echo == Echo::Off || names_secret(prompt)
}

/// It says that it wants a password.
fn names_secret(prompt: &str) -> bool {
    let prompt = prompt.to_lowercase();
    let word = |w: &str| ["pin", "otp", "cvv"].contains(&w);
    ["passw", "passphrase", "passcode", "secret", "token", "credential", "verification code", "security code", "one-time", "2fa", "api key", "private key"].iter().any(|w| prompt.contains(w))
        || prompt.split(|c: char| !c.is_alphanumeric()).any(word)
}

/// The handover where a program leads the session: the person types a line
/// for each thing asked, until the program goes on by itself.
async fn type_for_them(ctx: &ToolContext, session: Arc<Session>) -> ToolOutcome {
    use crate::live::prompter::{type_in, Typed};
    let ended = || format!("The program exited during the handover ({}).", status(&session));
    let mut answers = 0;
    let how = loop {
        if over(&session) {
            break ended();
        }
        let line = asked_in(&session);
        let rows = screen_rows(&session);
        let prompt = if line.is_empty() { rows.iter().rev().find(|r| !r.trim().is_empty()).map(|r| r.trim().to_string()).unwrap_or_else(|| session.command.clone()) } else { line.clone() };
        let of = session.clone();
        let echo = tokio::task::spawn_blocking(move || echo(&of)).await.unwrap_or(Echo::Unsure);
        let secret = hidden(echo, &prompt);
        let screen = rows.join("\n");
        let bytes: Vec<u8> = match type_in(ctx, &session.program, &prompt, screen.trim_matches('\n'), secret).await {
            Typed::Stopped => return ToolOutcome::err("The handover was stopped. Nothing more was typed."),
            Typed::Closed => break "The user closed the handover without typing anything more.".to_string(),
            Typed::Keys(keys) => {
                let app_cursor = session.parser.lock().unwrap().screen().application_cursor();
                keys.iter().filter_map(|key| encode_key(key, app_cursor)).flatten().collect()
            }
            Typed::Text(text) => {
                let text = text.trim_end_matches(['\r', '\n']);
                if secret && keep_secret(text, echo, &prompt) {
                    let mut unseen = session.unseen.lock().unwrap();
                    if !unseen.iter().any(|t| t == text) {
                        unseen.push(text.to_string());
                    }
                }
                format!("{}\r", text.replace("\r\n", "\r").replace('\n', "\r")).into_bytes()
            }
        };
        let before = session.generation.load(Ordering::SeqCst);
        if send(&session, &bytes).is_err() {
            break ended();
        }
        answers += 1;
        *session.last_used.lock().unwrap() = Instant::now();
        session.pending_line.lock().unwrap().clear();
        if !came_to_rest(&session, before).await {
            break "The user typed for the program, and it works on it.".to_string();
        }
        // It asks for more, and not for the next command.
        if !over(&session) && !asked_in(&session).ends_with([':', '?', ']', ')']) {
            break "The user typed for the program.".to_string();
        }
    };
    session.last_view.lock().unwrap().clear();
    let count = match answers {
        0 => "nothing".to_string(),
        1 => "one line".to_string(),
        n => format!("{n} lines"),
    };
    ToolOutcome::ok(format!("{how} They typed {count}; what it was is not recorded. The program's screen now:\n{}", view(&session, None, false)))
}

/// Whether the program answered what was typed, once it is quiet again.
async fn came_to_rest(session: &Session, before: u64) -> bool {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(10) && !over(session) {
        let answered = session.generation.load(Ordering::SeqCst) != before;
        if answered && session.last_output.lock().unwrap().elapsed() >= Duration::from_millis(400) {
            return true;
        }
        if !answered && started.elapsed() >= Duration::from_secs(2) {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    over(session)
}

fn terminal_size() -> (u16, u16) {
    use meccha_sys::term::{size, Stream};
    size(Stream::Out).filter(|(_, rows)| *rows > 0).map_or((24, 80), |(cols, rows)| (rows as u16, cols as u16))
}

fn resize(session: &Session, rows: u16, cols: u16) {
    let _ = session.master.lock().unwrap().resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
    if let (Some(r), Some(c)) = (std::num::NonZeroU16::new(rows), std::num::NonZeroU16::new(cols)) {
        session.parser.lock().unwrap().set_size(r, c);
    }
    *session.size.lock().unwrap() = (rows, cols);
}

/// Bytes a decoded key sends to the program.
fn key_bytes(key: &crate::input::Key, app_cursor: bool, bracketed: bool) -> Vec<u8> {
    use crate::input::Key;
    let named = |name: &str| encode_key(name, app_cursor).unwrap_or_default();
    match key {
        Key::Char(c) => c.to_string().into_bytes(),
        Key::Enter => b"\r".to_vec(),
        Key::AltEnter => b"\x1b\r".to_vec(),
        Key::Tab => b"\t".to_vec(),
        Key::BackTab => named("shift+tab"),
        Key::Backspace => b"\x7f".to_vec(),
        Key::Delete => named("delete"),
        Key::Esc => b"\x1b".to_vec(),
        Key::Up => named("up"),
        Key::Down => named("down"),
        Key::Left => named("left"),
        Key::Right => named("right"),
        Key::Home => named("home"),
        Key::End => named("end"),
        Key::WordLeft => b"\x1bb".to_vec(),
        Key::WordRight => b"\x1bf".to_vec(),
        Key::PageUp => named("pageup"),
        Key::PageDown => named("pagedown"),
        Key::Ctrl(c) => encode_key(&format!("ctrl+{c}"), app_cursor).unwrap_or_default(),
        Key::Paste(text) => {
            let body = text.replace('\n', "\r");
            if bracketed { format!("\x1b[200~{body}\x1b[201~").into_bytes() } else { body.into_bytes() }
        }
        _ => Vec::new(),
    }
}

fn handover_ui(session: &Arc<Session>, color: bool) -> Result<String, String> {
    let mut dialog = crate::select::Dialog::open(color).ok_or("the terminal is not interactive")?;
    let saved = *session.size.lock().unwrap();
    let out = |s: &str| {
        let mut o = std::io::stdout().lock();
        let _ = o.write_all(s.as_bytes());
        let _ = o.flush();
    };
    let status_bar = |rows: u16, cols: u16| -> String {
        let text = format!(" Meccha handed you the terminal · {} · Ctrl+] hands it back ", session.command);
        let text: String = text.chars().take(cols as usize).collect();
        let pad = (cols as usize).saturating_sub(text.chars().count());
        let bar = if color { format!("\x1b[0;7m{text}{}\x1b[0m", " ".repeat(pad)) } else { format!("{text}{}", " ".repeat(pad)) };
        format!("\x1b7\x1b[{rows};1H{bar}\x1b8")
    };
    let draw_full = |rows: u16, cols: u16| {
        let p = session.parser.lock().unwrap();
        let screen = p.screen();
        let mut s = String::from("\x1b[H\x1b[2J");
        s.push_str(&screen.contents_formatted());
        s.push_str(&status_bar(rows, cols));
        s.push_str(&screen.cursor_state_formatted());
        out(&s);
        screen.clone()
    };
    out("\x1b[?1049h");
    let (mut rows, mut cols) = terminal_size();
    resize(session, rows.saturating_sub(1).max(2), cols);
    // Let the program redraw at the new size before the first frame.
    std::thread::sleep(Duration::from_millis(80));
    let mut prev = draw_full(rows, cols);
    let mut shown_gen = session.generation.load(Ordering::SeqCst);
    let how = loop {
        match dialog.read_key(Duration::from_millis(30)) {
            Ok(Some(crate::input::Key::Ctrl(']'))) => break "The user handed the terminal back.".to_string(),
            Ok(Some(key)) => {
                let (app, br) = {
                    let p = session.parser.lock().unwrap();
                    (p.screen().application_cursor(), p.screen().bracketed_paste())
                };
                let bytes = key_bytes(&key, app, br);
                if !bytes.is_empty() {
                    let _ = send(session, &bytes);
                }
            }
            Ok(None) => {}
            Err(()) => break "Input closed during the handover.".to_string(),
        }
        let (r, c) = terminal_size();
        if (r, c) != (rows, cols) {
            rows = r;
            cols = c;
            resize(session, rows.saturating_sub(1).max(2), cols);
            prev = draw_full(rows, cols);
            continue;
        }
        let gen = session.generation.load(Ordering::SeqCst);
        if gen != shown_gen {
            shown_gen = gen;
            let p = session.parser.lock().unwrap();
            let screen = p.screen();
            let mut s = screen.contents_diff(&prev);
            s.push_str(&status_bar(rows, cols));
            s.push_str(&screen.cursor_state_formatted());
            out(&s);
            prev = screen.clone();
        }
        if over(session) {
            std::thread::sleep(Duration::from_millis(300));
            break format!("The program exited during the handover ({}).", status(session));
        }
    };
    out("\x1b[?1049l\x1b[?25h");
    resize(session, saved.0, saved.1);
    drop(dialog);
    Ok(how)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(dir: &std::path::Path, session: &str) -> ToolContext {
        let mut ctx = crate::tools::tests::test_context(dir);
        ctx.session_id = session.to_string();
        ctx
    }

    #[tokio::test]
    async fn a_program_that_ended_is_over_though_its_console_stays_open() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path(), "over");
        // The job left behind keeps the terminal open.
        let command = if cfg!(windows) { "echo done" } else { "setsid sleep 4 & echo done" };
        let out = run(&ctx, &json!({"action": "start", "command": command, "wait_seconds": 2})).await;
        assert!(!out.is_error && out.output.contains("done"), "{}", out.output);
        let session = SESSIONS.lock().unwrap().iter().find(|s| s.owner == "over").cloned().unwrap();
        for _ in 0..200 {
            if over(&session) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(over(&session), "{}", status(&session));
        // So nobody is asked to type for it.
        let handed = type_for_them(&ctx, session.clone()).await;
        assert!(handed.output.contains("exited during the handover"), "{}", handed.output);
        let typed = run(&ctx, &json!({"action": "write", "id": session.id, "text": "x"})).await;
        assert!(typed.is_error && typed.output.contains("has exited"), "{}", typed.output);
        run(&ctx, &json!({"action": "kill", "id": session.id})).await;
    }

    #[test]
    fn keys_encode_for_the_programs_cursor_mode() {
        assert_eq!(encode_key("enter", false).unwrap(), b"\r");
        assert_eq!(encode_key("ctrl+c", false).unwrap(), vec![3]);
        assert_eq!(encode_key("up", false).unwrap(), b"\x1b[A");
        assert_eq!(encode_key("up", true).unwrap(), b"\x1bOA");
        assert_eq!(encode_key("alt+x", false).unwrap(), b"\x1bx");
        assert_eq!(encode_key("shift+tab", false).unwrap(), b"\x1b[Z");
        assert_eq!(encode_key("f5", false).unwrap(), b"\x1b[15~");
        assert!(encode_key("hyper+q", false).is_none());
    }

    #[test]
    fn logs_lose_escapes_and_keep_the_last_state_of_progress_lines() {
        assert_eq!(clean_log("\x1b[1;32mok\x1b[0m\r\n10%\r50%\r100%\ndone\x1b]0;title\x07"), "ok\n100%\ndone");
    }

    #[test]
    fn shell_lines_are_checked_as_commands_and_keys_alone_are_free() {
        assert!(matches!(access(&json!({"action": "start", "command": "python3 -i"})), Access::Like(t, v) if t == "Bash" && v["command"] == "python3 -i"));
        assert!(matches!(access(&json!({"action": "write", "id": "nope", "keys": ["up", "ctrl+c"]})), Access::ReadOnly));
        // Unknown session: not a shell, so typed text needs the terminal approval.
        assert!(matches!(access(&json!({"action": "write", "id": "nope", "text": "dd"})), Access::Ask));
        assert!(matches!(access(&json!({"action": "read", "id": "x"})), Access::ReadOnly));
    }

    #[tokio::test]
    async fn a_python_repl_keeps_state_and_shows_only_changed_rows() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path(), "term-test-python");
        let started = run(&ctx, &json!({"action": "start", "command": "python3 -q -i", "wait_for": ">>> ?$", "wait_seconds": 20})).await;
        assert!(!started.is_error, "{}", started.output);
        assert!(started.output.contains("wait_for matched") && started.output.contains(">>>"), "{}", started.output);
        let id = started.output.split_whitespace().nth(3).unwrap().to_string();
        let set = run(&ctx, &json!({"action": "write", "id": id, "text": "x = 6 * 7\n", "wait_for": ">>> ?$", "wait_seconds": 10})).await;
        assert!(!set.is_error, "{}", set.output);
        let shown = run(&ctx, &json!({"action": "write", "id": id, "text": "print(x)\n", "wait_for": "^42$", "wait_seconds": 10})).await;
        assert!(shown.output.contains("42") && shown.output.contains("changed"), "{}", shown.output);
        let log = run(&ctx, &json!({"action": "read", "id": id, "mode": "log"})).await;
        assert!(log.output.contains("print(x)") && !log.output.contains('\x1b'), "{}", log.output);
        let listed = run(&ctx, &json!({"action": "list"})).await;
        assert!(listed.output.contains(&id) && listed.output.contains("running"), "{}", listed.output);
        let leave = if cfg!(windows) { json!({"action": "write", "id": id, "text": "exit()\n", "wait_seconds": 10}) } else { json!({"action": "write", "id": id, "keys": ["ctrl+d"], "wait_seconds": 10}) };
        let mut exited = run(&ctx, &leave).await;
        // The screen can come to rest before the program is gone.
        for _ in 0..40 {
            if exited.output.contains("exited") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            exited = run(&ctx, &json!({"action": "read", "id": id})).await;
        }
        assert!(exited.output.contains("exited"), "{}", exited.output);
        assert!(stop(&id).is_some());
        assert!(find(&id).is_none());
    }

    #[tokio::test]
    async fn a_shell_session_tracks_the_typed_line_and_handover_is_refused_headless() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path(), "term-test-shell");
        let started = run(&ctx, &json!({"action": "start", "command": "bash --norc --noprofile -i", "settle_ms": 400})).await;
        assert!(!started.is_error, "{}", started.output);
        let id = started.output.split_whitespace().nth(3).unwrap().to_string();
        // Typing without Enter runs nothing: free. Enter then submits the
        // whole typed line, which is what gets checked.
        assert!(matches!(access(&json!({"action": "write", "id": id, "text": "rm -rf build"})), Access::ReadOnly));
        let typed = run(&ctx, &json!({"action": "write", "id": id, "text": "echo hi > out.txt"})).await;
        assert!(!typed.is_error, "{}", typed.output);
        match access(&json!({"action": "write", "id": id, "keys": ["enter"]})) {
            Access::Like(tool, input) => assert_eq!((tool.as_str(), input["command"].as_str().unwrap()), ("Bash", "echo hi > out.txt")),
            _ => panic!("enter must be checked as the typed command"),
        }
        let ran = run(&ctx, &json!({"action": "write", "id": id, "keys": ["enter"], "settle_ms": 300})).await;
        assert!(!ran.is_error, "{}", ran.output);
        for _ in 0..40 {
            if dir.path().join("out.txt").exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(std::fs::read_to_string(dir.path().join("out.txt")).unwrap().trim(), "hi");
        let refused = run(&ctx, &json!({"action": "handover", "id": id})).await;
        assert!(refused.is_error && refused.output.contains("AskUserQuestion"), "{}", refused.output);
        let killed = run(&ctx, &json!({"action": "kill", "id": id})).await;
        assert!(killed.output.contains("Killed"), "{}", killed.output);
    }

    #[test]
    fn device_queries_get_answers() {
        let mut p = vt100::Parser::new(std::num::NonZeroU16::new(10).unwrap(), std::num::NonZeroU16::new(40).unwrap(), 0);
        p.process(b"abc");
        assert_eq!(terminal_replies(b"\x1b[6n", p.screen()), "\x1b[1;4R");
        assert_eq!(terminal_replies(b"\x1b[c", p.screen()), "\x1b[?1;2c");
    }
}
