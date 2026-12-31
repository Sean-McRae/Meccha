//! `Debug`: a Debug Adapter Protocol client, over the same framed
//! transport as the language-server client. Launch or attach a program
//! under debugpy, lldb-dap, gdb (`-i dap`), dlv or any configured adapter;
//! set breakpoints; continue and step; read the stack, variables and
//! program output; evaluate expressions. Every stop returns a snapshot
//! (where, the source around it, the top frames and locals), so one call
//! answers "what is the state here".
//!
//! One session per agent session; an idle session is stopped after
//! [`IDLE`]. Adapters that are not installed are named with how to get
//! them.

use super::transport::{self, Framed, Inbox, Spawn};
use super::{int_arg, language_of, rel, str_arg};
use crate::provider::ToolDef;
use crate::tools::{ToolContext, ToolOutcome};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A session unused this long is stopped on the next call.
const IDLE: Duration = Duration::from_secs(30 * 60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const OUTPUT_CAP: usize = 64 * 1024;

/// A configured adapter (`code.debugAdapters.<name>` in settings).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AdapterConfig {
    /// Program, or program and arguments as an array.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// File extensions (without the dot) it debugs.
    #[serde(default, alias = "filetypes", skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
    /// `"stdio"` (default) or `"tcp"`: the adapter listens on the port
    /// substituted for `{port}` in its arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// Extra fields merged into every launch request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch: Option<Value>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub disabled: bool,
}

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "Debug",
        "Run a program under a real debugger (debugpy for Python, lldb-dap or gdb for Rust/C/C++, dlv for Go, or a configured adapter) to see actual runtime state instead of guessing. launch: start program (a script, or a built binary) with breakpoints [\"file:line\", ...]; it runs to the first breakpoint and returns a snapshot (location, source, stack, locals). break / clear: set or remove breakpoints (condition allowed). continue, next (step over), step (into), out: run on and return the next snapshot. stack, vars (expand a variable with name), eval (an expression in the stopped frame), output (what the program printed), stop. attach: to a running process (pid) or a listening adapter (port). Use for crashes, wrong values and control flow you cannot work out by reading.",
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["launch", "attach", "break", "clear", "continue", "next", "step", "out", "stack", "vars", "eval", "output", "stop", "status"]},
                "program": {"type": "string", "description": "launch: the script or binary."},
                "args": {"type": "array", "items": {"type": "string"}, "description": "launch: program arguments."},
                "cwd": {"type": "string"},
                "adapter": {"type": "string", "description": "Adapter name (debugpy, lldb-dap, gdb, dlv or a configured one); default by the program's language."},
                "breakpoints": {"type": "array", "items": {"type": "string"}, "description": "launch/break: \"file:line\" or \"file:line if condition\"."},
                "file": {"type": "string", "description": "break/clear: file (with line or lines)."},
                "line": {"type": "integer", "minimum": 1},
                "condition": {"type": "string", "description": "break: stop only when this expression is true."},
                "stop_on_entry": {"type": "boolean"},
                "pid": {"type": "integer", "description": "attach: process id."},
                "port": {"type": "integer", "description": "attach: a debug server listening on this port (e.g. debugpy --listen)."},
                "expression": {"type": "string", "description": "eval: expression to evaluate in the current frame."},
                "frame": {"type": "integer", "minimum": 0, "description": "vars/eval: stack frame index (0 = top)."},
                "name": {"type": "string", "description": "vars: a variable to expand (dotted path, e.g. self.items)."},
                "timeout": {"type": "integer", "minimum": 1, "description": "Seconds to wait for the program to stop (default 30)."}
            },
            "required": ["action"]
        }),
    )
}

// ---------------------------------------------------------------------------
// Adapters
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Adapter {
    name: String,
    program: PathBuf,
    args: Vec<String>,
    tcp: bool,
    launch: Value,
    env: HashMap<String, String>,
}

fn command_of(value: &Option<Value>, args: &[String]) -> Option<(String, Vec<String>)> {
    match value {
        Some(Value::String(s)) => Some((s.clone(), args.to_vec())),
        Some(Value::Array(items)) => {
            let mut parts: Vec<String> = items.iter().filter_map(Value::as_str).map(str::to_string).collect();
            if parts.is_empty() {
                return None;
            }
            let program = parts.remove(0);
            parts.extend(args.iter().cloned());
            Some((program, parts))
        }
        _ => None,
    }
}

/// Built-in adapters for a language, best first: (name, program, args,
/// tcp, install hint).
fn builtin(lang: &str) -> Vec<(&'static str, &'static str, Vec<&'static str>, bool, &'static str)> {
    match lang {
        "python" => vec![("debugpy", "python3", vec!["-m", "debugpy.adapter"], false, "pip install debugpy")],
        "rust" | "c" | "cpp" | "zig" | "swift" => vec![
            ("lldb-dap", "lldb-dap", vec![], false, "install LLDB (lldb-dap ships with LLVM 18+), or gdb 14+"),
            ("lldb-vscode", "lldb-vscode", vec![], false, ""),
            ("gdb", "gdb", vec!["-i", "dap"], false, ""),
        ],
        "go" => vec![("dlv", "dlv", vec!["dap", "--listen", "127.0.0.1:{port}"], true, "go install github.com/go-delve/delve/cmd/dlv@latest")],
        _ => Vec::new(),
    }
}

/// Whether a built-in adapter can run here (debugpy importable, gdb new
/// enough for DAP).
fn usable(name: &str, program: &Path) -> bool {
    let probe = |args: &[&str]| std::process::Command::new(program).args(args).stdin(std::process::Stdio::null()).output().ok();
    match name {
        "debugpy" => probe(&["-c", "import debugpy"]).is_some_and(|o| o.status.success()),
        "gdb" => probe(&["--version"]).is_some_and(|o| {
            let text = String::from_utf8_lossy(&o.stdout);
            text.split_whitespace().find_map(|w| w.split('.').next().and_then(|m| m.parse::<u32>().ok())).is_some_and(|major| major >= 14)
        }),
        _ => true,
    }
}

fn find_adapter(ctx: &ToolContext, wanted: Option<&str>, program: Option<&Path>) -> Result<Adapter, String> {
    let configured = &super::settings(ctx).debug_adapters;
    let ext = program.and_then(|p| p.extension()).and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    // A compiled binary has no extension: debug it natively.
    let lang = program.and_then(language_of).unwrap_or(if ext.is_empty() { "c" } else { "" });
    for (name, config) in configured {
        if config.disabled || wanted.is_some_and(|w| w != name) || (wanted.is_none() && !config.extensions.iter().any(|e| e.trim_start_matches('.') == ext)) {
            continue;
        }
        let Some((command, args)) = command_of(&config.command, &config.args) else { continue };
        let Some(path) = super::find_executable(&command) else { return Err(format!("Debug adapter `{name}` is configured with `{command}`, which is not installed.")) };
        return Ok(Adapter { name: name.clone(), program: path, args, tcp: config.transport.as_deref() == Some("tcp"), launch: config.launch.clone().unwrap_or(Value::Null), env: config.env.clone() });
    }
    let langs: Vec<&str> = match wanted {
        Some(_) => vec!["python", "rust", "go"],
        None => vec![lang],
    };
    let mut hints = Vec::new();
    for lang in langs {
        for (name, command, args, tcp, hint) in builtin(lang) {
            if wanted.is_some_and(|w| w != name) || configured.get(name).is_some_and(|c| c.disabled) {
                continue;
            }
            match super::find_executable(command) {
                Some(path) if usable(name, &path) => {
                    return Ok(Adapter { name: name.to_string(), program: path, args: args.iter().map(|a| a.to_string()).collect(), tcp, launch: Value::Null, env: HashMap::new() });
                }
                _ if !hint.is_empty() => hints.push(format!("{name} ({hint})")),
                _ => {}
            }
        }
    }
    if hints.is_empty() {
        Err(format!(
            "No debug adapter for {}. Configure one in settings: \"code\": {{\"debugAdapters\": {{\"name\": {{\"command\": [\"adapter\", \"--stdio\"], \"extensions\": [\"{ext}\"]}}}}}}.",
            program.map(|p| p.display().to_string()).unwrap_or_else(|| "this program".into())
        ))
    } else {
        Err(format!("No debug adapter is installed for this program. Install one of: {}.", hints.join("; ")))
    }
}

// ---------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------

#[derive(Default)]
struct State {
    /// The thread that last stopped.
    thread: Option<i64>,
    /// The last `stopped` event's body, while stopped.
    stopped: Option<Value>,
    /// Why the program ended (exit code), once it has.
    ended: Option<String>,
    output: String,
    initialized: bool,
    /// Bumped on every stop, continue and end.
    generation: u64,
    events: VecDeque<Value>,
}

struct SessionInbox {
    pending: Mutex<HashMap<i64, tokio::sync::oneshot::Sender<Value>>>,
    state: Mutex<State>,
    changed: tokio::sync::watch::Sender<u64>,
}

impl Inbox for SessionInbox {
    fn message(&self, from: &Framed, message: Value) {
        match message.get("type").and_then(Value::as_str) {
            Some("response") => {
                let seq = message.get("request_seq").and_then(Value::as_i64).unwrap_or(-1);
                if let Some(tx) = self.pending.lock().unwrap().remove(&seq) {
                    let _ = tx.send(message);
                }
            }
            Some("event") => {
                let event = message.get("event").and_then(Value::as_str).unwrap_or("");
                let body = message.get("body").cloned().unwrap_or(Value::Null);
                let mut state = self.state.lock().unwrap();
                match event {
                    "initialized" => state.initialized = true,
                    "stopped" => {
                        state.thread = body.get("threadId").and_then(Value::as_i64).or(state.thread);
                        state.stopped = Some(body.clone());
                        state.generation += 1;
                    }
                    "continued" => {
                        state.stopped = None;
                    }
                    "exited" => {
                        state.ended = Some(format!("exited with code {}", body.get("exitCode").and_then(Value::as_i64).unwrap_or(0)));
                        state.stopped = None;
                        state.generation += 1;
                    }
                    "terminated" => {
                        if state.ended.is_none() {
                            state.ended = Some("terminated".into());
                        }
                        state.stopped = None;
                        state.generation += 1;
                    }
                    "output" => {
                        let category = body.get("category").and_then(Value::as_str).unwrap_or("console");
                        if category != "telemetry" {
                            let text = body.get("output").and_then(Value::as_str).unwrap_or("");
                            state.output.push_str(text);
                            if state.output.len() > OUTPUT_CAP {
                                let cut = state.output.len() - OUTPUT_CAP;
                                let cut = (cut..state.output.len()).find(|&i| state.output.is_char_boundary(i)).unwrap_or(0);
                                state.output.drain(..cut);
                            }
                        }
                    }
                    _ => {}
                }
                state.events.push_back(message.clone());
                if state.events.len() > 200 {
                    state.events.pop_front();
                }
                drop(state);
                self.changed.send_modify(|n| *n = n.wrapping_add(1));
            }
            Some("request") => {
                // Reverse requests (runInTerminal, startDebugging): declined;
                // launches ask for the internal console.
                let seq = message.get("seq").and_then(Value::as_i64).unwrap_or(0);
                let command = message.get("command").and_then(Value::as_str).unwrap_or("");
                let _ = from.send(&json!({"seq": 0, "type": "response", "request_seq": seq, "success": false, "command": command, "message": "not supported by this client"}));
            }
            _ => {}
        }
    }

    fn closed(&self, _stderr: &str) {
        let mut state = self.state.lock().unwrap();
        if state.ended.is_none() {
            state.ended = Some("the debug adapter exited".into());
        }
        state.generation += 1;
        drop(state);
        self.pending.lock().unwrap().clear();
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }
}

/// Per file: (line, condition).
type Breakpoints = BTreeMap<PathBuf, Vec<(usize, Option<String>)>>;

struct Session {
    framed: Arc<Framed>,
    inbox: Arc<SessionInbox>,
    seq: AtomicI64,
    adapter: String,
    capabilities: Mutex<Value>,
    breakpoints: Mutex<Breakpoints>,
    used: Mutex<Instant>,
}

impl Session {
    async fn start(adapter: &Adapter, cwd: &Path) -> Result<Arc<Session>, String> {
        let (tx, _rx) = tokio::sync::watch::channel(0u64);
        let inbox = Arc::new(SessionInbox { pending: Mutex::new(HashMap::new()), state: Mutex::new(State::default()), changed: tx });
        let framed = if adapter.tcp {
            let port = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map(|a| a.port()).map_err(|e| e.to_string())?;
            let args: Vec<String> = adapter.args.iter().map(|a| a.replace("{port}", &port.to_string())).collect();
            let spawn = Spawn { program: adapter.program.clone(), args, cwd: cwd.to_path_buf(), env: adapter.env.clone() };
            let (child, log) = transport::spawn_listener(&spawn).map_err(|e| format!("could not start {}: {e}", adapter.name))?;
            let addr: std::net::SocketAddr = ([127, 0, 0, 1], port).into();
            let inbox_dyn: Arc<dyn Inbox> = inbox.clone();
            tokio::task::spawn_blocking(move || Framed::connect(addr, Some(child), inbox_dyn, Duration::from_secs(15)))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| format!("{} did not accept a connection: {e} {}", adapter.name, transport::last_lines(&log.lock().unwrap(), 5)))?
        } else {
            let spawn = Spawn { program: adapter.program.clone(), args: adapter.args.clone(), cwd: cwd.to_path_buf(), env: adapter.env.clone() };
            Framed::spawn(&spawn, inbox.clone()).map_err(|e| format!("could not start {}: {e}", adapter.name))?
        };
        let session = Arc::new(Session {
            framed,
            inbox,
            seq: AtomicI64::new(1),
            adapter: adapter.name.clone(),
            capabilities: Mutex::new(Value::Null),
            breakpoints: Mutex::new(BTreeMap::new()),
            used: Mutex::new(Instant::now()),
        });
        let caps = session
            .request(
                "initialize",
                json!({"clientID": "meccha", "clientName": "Meccha", "adapterID": adapter.name, "pathFormat": "path", "linesStartAt1": true, "columnsStartAt1": true, "supportsVariableType": true, "supportsRunInTerminalRequest": false, "locale": "en"}),
            )
            .await?;
        *session.capabilities.lock().unwrap() = caps;
        Ok(session)
    }

    fn send_request(&self, command: &str, arguments: Value) -> Result<tokio::sync::oneshot::Receiver<Value>, String> {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.inbox.pending.lock().unwrap().insert(seq, tx);
        if let Err(err) = self.framed.send(&json!({"seq": seq, "type": "request", "command": command, "arguments": arguments})) {
            self.inbox.pending.lock().unwrap().remove(&seq);
            return Err(format!("the debug adapter is gone ({err}) {}", self.framed.stderr_tail()));
        }
        Ok(rx)
    }

    async fn reply(&self, command: &str, rx: tokio::sync::oneshot::Receiver<Value>, timeout: Duration) -> Result<Value, String> {
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(response)) => {
                if response.get("success").and_then(Value::as_bool).unwrap_or(false) {
                    Ok(response.get("body").cloned().unwrap_or(Value::Null))
                } else {
                    let message = response.get("message").and_then(Value::as_str).unwrap_or("failed");
                    let detail = response.pointer("/body/error/format").and_then(Value::as_str).unwrap_or("");
                    Err(format!("{command}: {message}{}", if detail.is_empty() || detail == message { String::new() } else { format!(" ({detail})") }))
                }
            }
            Ok(Err(_)) => Err(format!("{command}: the debug adapter exited. {}", transport::last_lines(&self.framed.stderr_tail(), 8))),
            Err(_) => Err(format!("{command}: no reply in {}s", timeout.as_secs())),
        }
    }

    async fn request(&self, command: &str, arguments: Value) -> Result<Value, String> {
        *self.used.lock().unwrap() = Instant::now();
        let rx = self.send_request(command, arguments)?;
        self.reply(command, rx, REQUEST_TIMEOUT).await
    }

    fn generation(&self) -> u64 {
        self.inbox.state.lock().unwrap().generation
    }

    /// Wait until something past `generation` happens (a stop or the end).
    async fn wait_past(&self, generation: u64, timeout: Duration) -> bool {
        let mut rx = self.inbox.changed.subscribe();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if self.generation() > generation {
                return true;
            }
            if tokio::time::timeout_at(deadline, rx.changed()).await.is_err() {
                return self.generation() > generation;
            }
        }
    }

    async fn wait_initialized(&self, timeout: Duration) -> bool {
        let mut rx = self.inbox.changed.subscribe();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if self.inbox.state.lock().unwrap().initialized {
                return true;
            }
            if tokio::time::timeout_at(deadline, rx.changed()).await.is_err() {
                return self.inbox.state.lock().unwrap().initialized;
            }
        }
    }

    fn supports(&self, capability: &str) -> bool {
        self.capabilities.lock().unwrap().get(capability).and_then(Value::as_bool).unwrap_or(false)
    }

    async fn set_breakpoints(&self, file: &Path) -> Result<Vec<String>, String> {
        let lines = self.breakpoints.lock().unwrap().get(file).cloned().unwrap_or_default();
        let source = json!({"path": file.display().to_string(), "name": file.file_name().and_then(|n| n.to_str()).unwrap_or("")});
        let bps: Vec<Value> = lines.iter().map(|(line, cond)| match cond {
            Some(c) => json!({"line": line, "condition": c}),
            None => json!({"line": line}),
        }).collect();
        let body = self.request("setBreakpoints", json!({"source": source, "breakpoints": bps, "lines": lines.iter().map(|(l, _)| l).collect::<Vec<_>>()})).await?;
        let mut notes = Vec::new();
        for (i, bp) in body.get("breakpoints").and_then(Value::as_array).cloned().unwrap_or_default().iter().enumerate() {
            let verified = bp.get("verified").and_then(Value::as_bool).unwrap_or(false);
            let want = lines.get(i).map(|(l, _)| *l).unwrap_or(0);
            let actual = bp.get("line").and_then(Value::as_u64).map(|l| l as usize).unwrap_or(want);
            if !verified {
                let why = bp.get("message").and_then(Value::as_str).unwrap_or("not verified yet (the code may not be loaded)");
                notes.push(format!("line {want}: {why}"));
            } else if actual != want {
                notes.push(format!("line {want} moved to {actual}"));
            }
        }
        Ok(notes)
    }

    fn kill(&self) {
        self.framed.kill();
    }
}

fn sessions() -> &'static Mutex<HashMap<String, Arc<Session>>> {
    static SESSIONS: OnceLock<Mutex<HashMap<String, Arc<Session>>>> = OnceLock::new();
    SESSIONS.get_or_init(Default::default)
}

/// The session's live debug session, reaping it when idle or dead.
fn current(ctx: &ToolContext) -> Option<Arc<Session>> {
    let mut all = sessions().lock().unwrap();
    let session = all.get(&ctx.session_id)?.clone();
    let idle = session.used.lock().unwrap().elapsed() > IDLE;
    if idle || !session.framed.is_alive() {
        session.kill();
        all.remove(&ctx.session_id);
        return if idle { None } else { Some(session) };
    }
    Some(session)
}

// ---------------------------------------------------------------------------
// Snapshots
// ---------------------------------------------------------------------------

async fn frames(session: &Session, levels: usize) -> Result<Vec<Value>, String> {
    let thread = session.inbox.state.lock().unwrap().thread.unwrap_or(1);
    let body = session.request("stackTrace", json!({"threadId": thread, "startFrame": 0, "levels": levels})).await?;
    Ok(body.get("stackFrames").and_then(Value::as_array).cloned().unwrap_or_default())
}

fn frame_location(ctx: &ToolContext, frame: &Value) -> String {
    let name = frame.get("name").and_then(Value::as_str).unwrap_or("?");
    let line = frame.get("line").and_then(Value::as_u64).unwrap_or(0);
    match frame.pointer("/source/path").and_then(Value::as_str) {
        Some(path) => format!("{name} at {}:{line}", rel(ctx, Path::new(path))),
        None => format!("{name} (no source{})", frame.pointer("/source/name").and_then(Value::as_str).map(|n| format!(": {n}")).unwrap_or_default()),
    }
}

fn value_text(var: &Value) -> String {
    let value = var.get("value").and_then(Value::as_str).unwrap_or("");
    let kind = var.get("type").and_then(Value::as_str).filter(|t| !t.is_empty()).map(|t| format!(": {t}")).unwrap_or_default();
    format!("{}{kind} = {}", var.get("name").and_then(Value::as_str).unwrap_or("?"), crate::tools::truncate_text(value, 160))
}

async fn locals(session: &Session, frame_id: i64, max: usize) -> Result<Vec<String>, String> {
    let scopes = session.request("scopes", json!({"frameId": frame_id})).await?;
    let mut out = Vec::new();
    for scope in scopes.get("scopes").and_then(Value::as_array).cloned().unwrap_or_default() {
        if scope.get("expensive").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        let name = scope.get("name").and_then(Value::as_str).unwrap_or("Scope");
        let reference = scope.get("variablesReference").and_then(Value::as_i64).unwrap_or(0);
        if reference == 0 {
            continue;
        }
        let vars = session.request("variables", json!({"variablesReference": reference})).await?;
        let vars = vars.get("variables").and_then(Value::as_array).cloned().unwrap_or_default();
        // Python's special and module-level clutter.
        let shown: Vec<String> = vars.iter().filter(|v| !v.get("name").and_then(Value::as_str).unwrap_or("").starts_with("__")).take(max).map(value_text).collect();
        if !shown.is_empty() {
            out.push(format!("{name}:"));
            out.extend(shown.into_iter().map(|s| format!("  {s}")));
            if vars.len() > max {
                out.push(format!("  (+{} more; vars with name to expand)", vars.len() - max));
            }
        }
        if out.len() > max * 2 {
            break;
        }
    }
    Ok(out)
}

/// Where the program is and what it holds, after a stop or the end.
async fn snapshot(ctx: &ToolContext, session: &Session) -> String {
    let (stopped, ended, output) = {
        let state = session.inbox.state.lock().unwrap();
        (state.stopped.clone(), state.ended.clone(), state.output.clone())
    };
    let tail = |text: &str| {
        let lines: Vec<&str> = text.lines().collect();
        let start = lines.len().saturating_sub(15);
        lines[start..].join("\n")
    };
    if let Some(ended) = ended {
        let mut out = format!("The program {ended}.");
        if !output.trim().is_empty() {
            out.push_str(&format!("\nOutput (last lines):\n{}", tail(&output)));
        }
        return out;
    }
    let Some(stopped) = stopped else {
        return "The program is running (not stopped). Use continue with a timeout, set a breakpoint, or stop.".into();
    };
    let reason = stopped.get("reason").and_then(Value::as_str).unwrap_or("paused");
    let detail = stopped.get("text").or_else(|| stopped.get("description")).and_then(Value::as_str).unwrap_or("");
    let mut out = format!("Stopped ({reason}{})", if detail.is_empty() { String::new() } else { format!(": {detail}") });
    let frames = match frames(session, 20).await {
        Ok(f) => f,
        Err(err) => return format!("{out}; the stack could not be read: {err}"),
    };
    let Some(top) = frames.first() else { return format!("{out}; no stack frames.") };
    out.push_str(&format!(" in {}", frame_location(ctx, top)));
    if let (Some(path), Some(line)) = (top.pointer("/source/path").and_then(Value::as_str), top.get("line").and_then(Value::as_u64)) {
        if let Ok(text) = crate::code::read_to_string(path) {
            let line = line as usize;
            for (i, l) in text.lines().enumerate().skip(line.saturating_sub(4)).take(7) {
                out.push_str(&format!("\n{}{:>5}\t{l}", if i + 1 == line { "→" } else { " " }, i + 1));
            }
        }
    }
    if frames.len() > 1 {
        out.push_str("\nStack:");
        for (i, f) in frames.iter().take(8).enumerate() {
            out.push_str(&format!("\n  #{i} {}", frame_location(ctx, f)));
        }
        if frames.len() > 8 {
            out.push_str(&format!("\n  (+{} more frames)", frames.len() - 8));
        }
    }
    if let Some(id) = top.get("id").and_then(Value::as_i64) {
        match locals(session, id, 20).await {
            Ok(lines) if !lines.is_empty() => {
                out.push('\n');
                out.push_str(&lines.join("\n"));
            }
            Ok(_) => {}
            Err(err) => out.push_str(&format!("\n(locals unavailable: {err})")),
        }
    }
    if !output.trim().is_empty() {
        out.push_str(&format!("\nOutput so far (last lines):\n{}", tail(&output)));
    }
    out
}

// ---------------------------------------------------------------------------
// The tool
// ---------------------------------------------------------------------------

/// "file:line" or "file:line if cond" → (path, line, condition).
fn parse_breakpoint(ctx: &ToolContext, spec: &str) -> Result<(PathBuf, usize, Option<String>), String> {
    let (location, condition) = match spec.split_once(" if ") {
        Some((l, c)) => (l.trim(), Some(c.trim().to_string())),
        None => (spec.trim(), None),
    };
    let (file, line) = location.rsplit_once(':').ok_or_else(|| format!("Breakpoint `{spec}` should be file:line."))?;
    let line: usize = line.trim().parse().map_err(|_| format!("Breakpoint `{spec}` has no line number."))?;
    let path = crate::config::resolve_user_path(file.trim(), &ctx.cwd);
    if !path.exists() {
        return Err(format!("Breakpoint file {} does not exist.", rel(ctx, &path)));
    }
    Ok((meccha_sys::path::canonicalize(&path).unwrap_or(path), line, condition))
}

fn add_breakpoint(session: &Session, path: PathBuf, line: usize, condition: Option<String>) {
    let mut all = session.breakpoints.lock().unwrap();
    let list = all.entry(path).or_default();
    list.retain(|(l, _)| *l != line);
    list.push((line, condition));
    list.sort_by_key(|(l, _)| *l);
}

/// Default launch arguments per adapter.
fn launch_arguments(adapter: &str, program: &Path, args: &[String], cwd: &Path, stop_on_entry: bool) -> Value {
    let base = json!({"program": program.display().to_string(), "args": args, "cwd": cwd.display().to_string(), "stopOnEntry": stop_on_entry});
    let mut base = base.as_object().cloned().unwrap_or_default();
    match adapter {
        "debugpy" => {
            base.insert("console".into(), json!("internalConsole"));
            base.insert("justMyCode".into(), json!(false));
            base.insert("redirectOutput".into(), json!(true));
        }
        "dlv" => {
            base.insert("mode".into(), json!(if program.extension().is_some_and(|e| e == "go") || program.is_dir() { "debug" } else { "exec" }));
        }
        _ => {}
    }
    Value::Object(base)
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(run_unboxed(ctx, input))
}

async fn run_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(action) = str_arg(input, "action") else { return ToolOutcome::err("Debug requires 'action'.") };
    let timeout = Duration::from_secs(int_arg(input, "timeout", 30, 1, crate::tools::LONGEST_WAIT));
    match action {
        "launch" | "attach" => start(ctx, input, action == "attach", timeout).await,
        "status" => match current(ctx) {
            Some(session) => {
                let bps: Vec<String> = session.breakpoints.lock().unwrap().iter().flat_map(|(p, ls)| ls.iter().map(move |(l, _)| format!("{}:{l}", rel(ctx, p)))).collect();
                ToolOutcome::ok(format!("Debugging with {}. Breakpoints: {}.\n{}", session.adapter, if bps.is_empty() { "none".into() } else { bps.join(", ") }, snapshot(ctx, &session).await))
            }
            None => ToolOutcome::ok("No debug session. Start one with action=launch."),
        },
        _ => {
            let Some(session) = current(ctx) else { return ToolOutcome::err("No debug session is running; start one with action=launch (or attach).") };
            match action {
                "stop" => {
                    let rx = session.send_request("disconnect", json!({"terminateDebuggee": true}));
                    if let Ok(rx) = rx {
                        let _ = session.reply("disconnect", rx, Duration::from_secs(5)).await;
                    }
                    session.kill();
                    sessions().lock().unwrap().remove(&ctx.session_id);
                    let output = session.inbox.state.lock().unwrap().output.clone();
                    ToolOutcome::ok(format!("Debug session stopped.{}", if output.trim().is_empty() { String::new() } else { format!(" Output (last lines):\n{}", output.lines().rev().take(10).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n")) }))
                }
                "break" | "clear" => breakpoints(ctx, &session, input, action == "clear").await,
                "continue" | "next" | "step" | "out" => resume(ctx, &session, action, timeout).await,
                "stack" => match frames(&session, 50).await {
                    Ok(frames) if frames.is_empty() => ToolOutcome::ok("No stack frames (the program is not stopped)."),
                    Ok(frames) => ToolOutcome::ok(frames.iter().enumerate().map(|(i, f)| format!("#{i} {}", frame_location(ctx, f))).collect::<Vec<_>>().join("\n")),
                    Err(err) => ToolOutcome::err(err),
                },
                "vars" => vars(&session, input).await,
                "eval" => {
                    let Some(expression) = str_arg(input, "expression") else { return ToolOutcome::err("eval needs 'expression'.") };
                    let frame_id = match frame_id(&session, input).await {
                        Ok(id) => id,
                        Err(err) => return ToolOutcome::err(err),
                    };
                    match session.request("evaluate", json!({"expression": expression, "frameId": frame_id, "context": "repl"})).await {
                        Ok(body) => ToolOutcome::ok(format!("{expression} = {}{}", body.get("result").and_then(Value::as_str).unwrap_or(""), body.get("type").and_then(Value::as_str).filter(|t| !t.is_empty()).map(|t| format!("  ({t})")).unwrap_or_default())),
                        Err(err) => ToolOutcome::err(err),
                    }
                }
                "output" => {
                    let output = session.inbox.state.lock().unwrap().output.clone();
                    ToolOutcome::ok(if output.is_empty() { "No program output yet.".to_string() } else { output })
                }
                other => ToolOutcome::err(format!("Unknown Debug action '{other}'.")),
            }
        }
    }
}

async fn frame_id(session: &Session, input: &Value) -> Result<i64, String> {
    let index = input.get("frame").and_then(Value::as_u64).unwrap_or(0) as usize;
    let frames = frames(session, index + 1).await?;
    frames.get(index).and_then(|f| f.get("id")).and_then(Value::as_i64).ok_or_else(|| format!("No frame #{index} (the program may not be stopped)."))
}

/// The command a launch runs the program as, for the permission engine:
/// what running it without a debugger would be (`python3 app.py --x`,
/// `./target/debug/app`).
pub fn launch_command(input: &Value) -> Option<String> {
    // Started in another folder, its arguments are read from there; the
    // program itself is found from the project (`start`).
    let folder = str_arg(input, "cwd");
    let mut program = str_arg(input, "program")?.to_string();
    if folder.is_some() {
        program = crate::config::resolve_user_path(&program, &crate::shell::judge_cwd()).display().to_string();
    }
    let runner: &[&str] = match language_of(Path::new(&program)) {
        Some("python") => &["python3"],
        Some("javascript" | "javascriptreact" | "typescript" | "typescriptreact") => &["node"],
        Some("go") => &["go", "run"],
        _ => &[],
    };
    let args = input.get("args").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>()).unwrap_or_default();
    let words: Vec<String> = runner.iter().map(|w| w.to_string()).chain(std::iter::once(program)).chain(args).collect();
    let command = words.iter().map(|w| super::shell_word(w)).collect::<Vec<_>>().join(" ");
    Some(super::started_in(folder, command))
}

async fn start(ctx: &ToolContext, input: &Value, attach: bool, timeout: Duration) -> ToolOutcome {
    if let Some(old) = sessions().lock().unwrap().remove(&ctx.session_id) {
        old.kill();
    }
    let program = str_arg(input, "program").map(|p| crate::config::resolve_user_path(p, &ctx.cwd));
    if !attach {
        match &program {
            None => return ToolOutcome::err("launch needs 'program' (a script, or a built binary)."),
            Some(p) if !p.exists() => return ToolOutcome::err(format!("{} does not exist. Build the program first for compiled languages.", rel(ctx, p))),
            Some(p) if language_of(p) == Some("rust") => {
                return ToolOutcome::err("Debug a built binary, not a .rs file: build with `cargo build` and pass target/debug/<name> as program (tests: the test binary cargo prints).")
            }
            _ => {}
        }
    }
    let cwd = str_arg(input, "cwd").map(|p| crate::config::resolve_user_path(p, &ctx.cwd)).unwrap_or_else(|| ctx.cwd.clone());
    let adapter = match find_adapter(ctx, str_arg(input, "adapter"), program.as_deref()) {
        Ok(a) => a,
        Err(err) => return ToolOutcome::err(err),
    };
    let session = match Session::start(&adapter, &cwd).await {
        Ok(s) => s,
        Err(err) => return ToolOutcome::err(format!("The debug adapter {} failed to start: {err}", adapter.name)),
    };
    let mut notes = Vec::new();
    for spec in input.get("breakpoints").and_then(Value::as_array).cloned().unwrap_or_default().iter().filter_map(Value::as_str) {
        match parse_breakpoint(ctx, spec) {
            Ok((path, line, cond)) => add_breakpoint(&session, path, line, cond),
            Err(err) => notes.push(err),
        }
    }
    let args: Vec<String> = input.get("args").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    let stop_on_entry = input.get("stop_on_entry").and_then(Value::as_bool).unwrap_or(false);
    let (command, mut arguments) = if attach {
        let mut a = serde_json::Map::new();
        if let Some(pid) = input.get("pid").and_then(Value::as_u64) {
            a.insert("processId".into(), json!(pid));
            a.insert("pid".into(), json!(pid));
        }
        if let Some(port) = input.get("port").and_then(Value::as_u64) {
            a.insert("connect".into(), json!({"host": "127.0.0.1", "port": port}));
            a.insert("port".into(), json!(port));
        }
        if a.is_empty() {
            session.kill();
            return ToolOutcome::err("attach needs 'pid' or 'port'.");
        }
        ("attach", Value::Object(a))
    } else {
        ("launch", launch_arguments(&adapter.name, program.as_deref().unwrap_or(Path::new("")), &args, &cwd, stop_on_entry))
    };
    if let (Some(extra), Some(map)) = (adapter.launch.as_object(), arguments.as_object_mut()) {
        for (k, v) in extra {
            map.insert(k.clone(), v.clone());
        }
    }
    let generation = session.generation();
    // DAP order: launch, then (on `initialized`) breakpoints and
    // configurationDone, then the launch reply.
    let launch_rx = match session.send_request(command, arguments) {
        Ok(rx) => rx,
        Err(err) => return ToolOutcome::err(err),
    };
    if !session.wait_initialized(Duration::from_secs(20)).await {
        let failure = match tokio::time::timeout(Duration::from_millis(200), launch_rx).await {
            Ok(Ok(reply)) => reply.get("message").and_then(Value::as_str).unwrap_or("").to_string(),
            _ => String::new(),
        };
        session.kill();
        return ToolOutcome::err(format!("{} did not get ready to {command}{}. {}", adapter.name, if failure.is_empty() { String::new() } else { format!(": {failure}") }, transport::last_lines(&session.framed.stderr_tail(), 8)));
    }
    let files: Vec<PathBuf> = session.breakpoints.lock().unwrap().keys().cloned().collect();
    for file in files {
        match session.set_breakpoints(&file).await {
            Ok(n) => notes.extend(n.into_iter().map(|n| format!("{}: {n}", rel(ctx, &file)))),
            Err(err) => notes.push(err),
        }
    }
    if session.supports("supportsConfigurationDoneRequest") {
        if let Err(err) = session.request("configurationDone", json!({})).await {
            notes.push(err);
        }
    }
    if let Err(err) = session.reply(command, launch_rx, REQUEST_TIMEOUT).await {
        session.kill();
        return ToolOutcome::err(format!("{} could not {command}: {err}", adapter.name));
    }
    sessions().lock().unwrap().insert(ctx.session_id.clone(), session.clone());
    let stopped = session.wait_past(generation, timeout).await;
    let mut out = format!("Debugging {} with {}.", program.as_deref().map(|p| rel(ctx, p)).unwrap_or_else(|| "the attached process".into()), adapter.name);
    for note in &notes {
        out.push_str(&format!("\nBreakpoint note: {note}"));
    }
    if !stopped {
        out.push_str(&format!("\nStill running after {}s without stopping (no breakpoint hit yet).", timeout.as_secs()));
        return ToolOutcome::ok(out);
    }
    out.push('\n');
    out.push_str(&snapshot(ctx, &session).await);
    ToolOutcome::ok(out)
}

async fn breakpoints(ctx: &ToolContext, session: &Session, input: &Value, clear: bool) -> ToolOutcome {
    let mut touched: Vec<PathBuf> = Vec::new();
    let mut notes = Vec::new();
    if clear {
        match str_arg(input, "file") {
            Some(file) => {
                let path = crate::config::resolve_user_path(file, &ctx.cwd);
                let path = meccha_sys::path::canonicalize(&path).unwrap_or(path);
                let line = input.get("line").and_then(Value::as_u64).map(|l| l as usize);
                let mut all = session.breakpoints.lock().unwrap();
                if let Some(list) = all.get_mut(&path) {
                    match line {
                        Some(line) => list.retain(|(l, _)| *l != line),
                        None => list.clear(),
                    }
                }
                touched.push(path);
            }
            None => {
                let mut all = session.breakpoints.lock().unwrap();
                touched.extend(all.keys().cloned());
                for list in all.values_mut() {
                    list.clear();
                }
            }
        }
    } else {
        let mut specs: Vec<String> = input.get("breakpoints").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
        if let (Some(file), Some(line)) = (str_arg(input, "file"), input.get("line").and_then(Value::as_u64)) {
            let condition = str_arg(input, "condition").map(|c| format!(" if {c}")).unwrap_or_default();
            specs.push(format!("{file}:{line}{condition}"));
        }
        if specs.is_empty() {
            return ToolOutcome::err("break needs file and line, or breakpoints.");
        }
        for spec in specs {
            match parse_breakpoint(ctx, &spec) {
                Ok((path, line, cond)) => {
                    add_breakpoint(session, path.clone(), line, cond);
                    touched.push(path);
                }
                Err(err) => notes.push(err),
            }
        }
    }
    touched.sort();
    touched.dedup();
    for file in &touched {
        match session.set_breakpoints(file).await {
            Ok(n) => notes.extend(n.into_iter().map(|n| format!("{}: {n}", rel(ctx, file)))),
            Err(err) => notes.push(err),
        }
    }
    let all: Vec<String> = session.breakpoints.lock().unwrap().iter().flat_map(|(p, ls)| ls.iter().map(move |(l, c)| format!("{}:{l}{}", rel(ctx, p), c.as_ref().map(|c| format!(" if {c}")).unwrap_or_default()))).collect();
    let mut out = format!("Breakpoints: {}.", if all.is_empty() { "none".to_string() } else { all.join(", ") });
    for note in notes {
        out.push_str(&format!("\nNote: {note}"));
    }
    ToolOutcome::ok(out)
}

async fn resume(ctx: &ToolContext, session: &Session, action: &str, timeout: Duration) -> ToolOutcome {
    let (thread, ended) = {
        let state = session.inbox.state.lock().unwrap();
        (state.thread.unwrap_or(1), state.ended.clone())
    };
    if let Some(ended) = ended {
        return ToolOutcome::ok(format!("The program already {ended}. Launch again to rerun."));
    }
    let command = match action {
        "continue" => "continue",
        "next" => "next",
        "step" => "stepIn",
        _ => "stepOut",
    };
    let generation = session.generation();
    if let Err(err) = session.request(command, json!({"threadId": thread})).await {
        return ToolOutcome::err(err);
    }
    if !session.wait_past(generation, timeout).await {
        return ToolOutcome::ok(format!("Running; it has not stopped within {}s. Call continue again with a longer timeout, add a breakpoint, or stop.", timeout.as_secs()));
    }
    ToolOutcome::ok(snapshot(ctx, session).await)
}

async fn vars(session: &Session, input: &Value) -> ToolOutcome {
    let id = match frame_id(session, input).await {
        Ok(id) => id,
        Err(err) => return ToolOutcome::err(err),
    };
    let Some(path) = str_arg(input, "name") else {
        return match locals(session, id, 100).await {
            Ok(lines) if lines.is_empty() => ToolOutcome::ok("No variables in this frame."),
            Ok(lines) => ToolOutcome::ok(lines.join("\n")),
            Err(err) => ToolOutcome::err(err),
        };
    };
    // Walk the dotted path through scopes, then children.
    let scopes = match session.request("scopes", json!({"frameId": id})).await {
        Ok(s) => s,
        Err(err) => return ToolOutcome::err(err),
    };
    let mut references: Vec<i64> = scopes.get("scopes").and_then(Value::as_array).cloned().unwrap_or_default().iter().filter_map(|s| s.get("variablesReference").and_then(Value::as_i64)).filter(|r| *r > 0).collect();
    let mut found: Option<Value> = None;
    for part in path.split('.') {
        let mut next = None;
        for reference in &references {
            let Ok(body) = session.request("variables", json!({"variablesReference": reference})).await else { continue };
            if let Some(var) = body.get("variables").and_then(Value::as_array).and_then(|vs| vs.iter().find(|v| v.get("name").and_then(Value::as_str).map(|n| n.trim_start_matches('*')) == Some(part)).cloned()) {
                next = Some(var);
                break;
            }
        }
        let Some(var) = next else { return ToolOutcome::err(format!("No variable `{part}` in `{path}` (frame {}).", input.get("frame").and_then(Value::as_u64).unwrap_or(0))) };
        references = vec![var.get("variablesReference").and_then(Value::as_i64).unwrap_or(0)];
        found = Some(var);
    }
    let var = found.unwrap_or(Value::Null);
    let mut out = value_text(&var);
    let reference = var.get("variablesReference").and_then(Value::as_i64).unwrap_or(0);
    if reference > 0 {
        if let Ok(body) = session.request("variables", json!({"variablesReference": reference})).await {
            let children = body.get("variables").and_then(Value::as_array).cloned().unwrap_or_default();
            for child in children.iter().take(100) {
                out.push_str(&format!("\n  {}", value_text(child)));
            }
            if children.len() > 100 {
                out.push_str(&format!("\n  (+{} more)", children.len() - 100));
            }
        }
    }
    ToolOutcome::ok(out)
}

#[cfg(test)]
mod tests {
    //! A fake debug adapter: this test binary run again with
    //! `MECCHA_FAKE_DAP=1`. It "runs" a text file line by line, stopping at
    //! breakpoints, with variables `line` and `x`.

    use super::*;
    use crate::code::transport::{read_message, write_message};

    #[test]
    fn fake_dap_adapter_main() {
        if std::env::var("MECCHA_FAKE_DAP").is_err() {
            return;
        }
        serve();
        std::process::exit(0);
    }

    fn serve() {
        let stdin = std::io::stdin();
        let mut reader = std::io::BufReader::new(stdin.lock());
        let mut out = std::io::stdout();
        let mut seq = 1000;
        let mut send = |out: &mut std::io::Stdout, mut message: Value| {
            seq += 1;
            message["seq"] = json!(seq);
            write_message(out, &message).unwrap();
        };
        let mut program = PathBuf::new();
        let mut lines = 0usize;
        let mut breakpoints: Vec<usize> = Vec::new();
        let mut at = 0usize;
        let mut launch_seq = Value::Null;
        while let Ok(Some(message)) = read_message(&mut reader) {
            let command = message.get("command").and_then(Value::as_str).unwrap_or("").to_string();
            let args = message.get("arguments").cloned().unwrap_or(Value::Null);
            let reply = |body: Value| json!({"type": "response", "request_seq": message["seq"], "success": true, "command": command, "body": body});
            match command.as_str() {
                "initialize" => send(&mut out, reply(json!({"supportsConfigurationDoneRequest": true}))),
                "launch" => {
                    program = PathBuf::from(args["program"].as_str().unwrap_or(""));
                    launch_seq = message["seq"].clone();
                    lines = crate::code::read_to_string(&program).map(|t| t.lines().count()).unwrap_or(0);
                    send(&mut out, json!({"type": "event", "event": "initialized"}));
                    // The launch reply comes after configurationDone.
                }
                "setBreakpoints" => {
                    breakpoints = args["breakpoints"].as_array().unwrap().iter().map(|b| b["line"].as_u64().unwrap() as usize).collect();
                    let verified: Vec<Value> = breakpoints.iter().map(|l| if *l <= lines { json!({"verified": true, "line": l}) } else { json!({"verified": false, "message": "no code on this line"}) }).collect();
                    send(&mut out, reply(json!({"breakpoints": verified})));
                }
                "configurationDone" => {
                    send(&mut out, reply(Value::Null));
                    send(&mut out, json!({"type": "response", "request_seq": launch_seq, "success": true, "command": "launch"}));
                    send(&mut out, json!({"type": "event", "event": "output", "body": {"category": "stdout", "output": "hello from the program\n"}}));
                    at = run_to(&breakpoints, 0, lines);
                    stop_or_exit(&mut out, &mut send, at, lines, "breakpoint");
                }
                "continue" => {
                    send(&mut out, reply(json!({"allThreadsContinued": true})));
                    at = run_to(&breakpoints, at, lines);
                    stop_or_exit(&mut out, &mut send, at, lines, "breakpoint");
                }
                "next" => {
                    send(&mut out, reply(Value::Null));
                    at += 1;
                    stop_or_exit(&mut out, &mut send, at, lines, "step");
                }
                "stackTrace" => send(&mut out, reply(json!({"stackFrames": [
                    {"id": 1, "name": "main", "line": at, "column": 1, "source": {"path": program.display().to_string()}},
                    {"id": 2, "name": "start", "line": 1, "column": 1, "source": {"path": program.display().to_string()}}
                ], "totalFrames": 2}))),
                "scopes" => send(&mut out, reply(json!({"scopes": [{"name": "Locals", "variablesReference": 10, "expensive": false}]}))),
                "variables" => {
                    let vars = if args["variablesReference"] == 10 {
                        json!([{"name": "line", "value": at.to_string(), "type": "int", "variablesReference": 0}, {"name": "items", "value": "[1, 2]", "type": "list", "variablesReference": 11}])
                    } else {
                        json!([{"name": "0", "value": "1", "variablesReference": 0}, {"name": "1", "value": "2", "variablesReference": 0}])
                    };
                    send(&mut out, reply(json!({"variables": vars})));
                }
                "evaluate" => send(&mut out, reply(json!({"result": format!("{}", at * 2), "variablesReference": 0}))),
                "disconnect" => {
                    send(&mut out, reply(Value::Null));
                    return;
                }
                _ => send(&mut out, json!({"type": "response", "request_seq": message["seq"], "success": false, "command": command, "message": "unsupported"})),
            }
        }
    }

    /// The next breakpoint after `from`, or past the end.
    fn run_to(breakpoints: &[usize], from: usize, lines: usize) -> usize {
        breakpoints.iter().copied().filter(|l| *l > from && *l <= lines).min().unwrap_or(lines + 1)
    }

    fn stop_or_exit(out: &mut std::io::Stdout, send: &mut impl FnMut(&mut std::io::Stdout, Value), at: usize, lines: usize, reason: &str) {
        if at > lines {
            send(out, json!({"type": "event", "event": "exited", "body": {"exitCode": 0}}));
            send(out, json!({"type": "event", "event": "terminated"}));
        } else {
            send(out, json!({"type": "event", "event": "stopped", "body": {"reason": reason, "threadId": 1}}));
        }
    }

    fn fake_context(dir: &Path) -> ToolContext {
        let exe = std::env::current_exe().unwrap().to_string_lossy().into_owned();
        let mut ctx = crate::tools::tests::test_context(dir);
        let code: crate::code::CodeSettings = serde_json::from_value(json!({
            "debugAdapters": {"fake": {"command": [exe, "code::dap::tests::fake_dap_adapter_main", "--exact", "--nocapture", "--test-threads=1"], "extensions": ["txt"], "env": {"MECCHA_FAKE_DAP": "1"}}}
        }))
        .unwrap();
        Arc::get_mut(&mut ctx.runtime).unwrap().loaded.settings.code = code;
        static N: AtomicI64 = AtomicI64::new(0);
        ctx.session_id = format!("dap-test-{}", N.fetch_add(1, Ordering::SeqCst));
        ctx
    }

    #[tokio::test]
    async fn launches_stops_steps_inspects_and_ends() {
        let dir = tempfile::tempdir().unwrap();
        let root = meccha_sys::path::canonicalize(&dir.path()).unwrap();
        let ctx = fake_context(&root);
        std::fs::write(root.join("prog.txt"), "one\ntwo\nthree\nfour\nfive\n").unwrap();
        let out = run(&ctx, &json!({"action": "launch", "program": "prog.txt", "breakpoints": ["prog.txt:2", "prog.txt:9"]})).await;
        assert!(!out.is_error, "{}", out.output);
        assert!(out.output.contains("Debugging prog.txt with fake."), "{}", out.output);
        assert!(out.output.contains("prog.txt: line 9: no code on this line"), "{}", out.output);
        assert!(out.output.contains("Stopped (breakpoint) in main at prog.txt:2"), "{}", out.output);
        assert!(out.output.contains("→    2\ttwo") && out.output.contains("#1 start at prog.txt:1"), "{}", out.output);
        assert!(out.output.contains("  line: int = 2") && out.output.contains("hello from the program"), "{}", out.output);
        let next = run(&ctx, &json!({"action": "next"})).await;
        assert!(next.output.contains("Stopped (step) in main at prog.txt:3"), "{}", next.output);
        let eval = run(&ctx, &json!({"action": "eval", "expression": "line * 2"})).await;
        assert_eq!(eval.output, "line * 2 = 6");
        let items = run(&ctx, &json!({"action": "vars", "name": "items"})).await;
        assert!(items.output.starts_with("items: list = [1, 2]") && items.output.contains("\n  1 = 2"), "{}", items.output);
        let bp = run(&ctx, &json!({"action": "break", "file": "prog.txt", "line": 5})).await;
        assert!(bp.output.contains("Breakpoints: prog.txt:2, prog.txt:5, prog.txt:9."), "{}", bp.output);
        let cont = run(&ctx, &json!({"action": "continue"})).await;
        assert!(cont.output.contains("at prog.txt:5"), "{}", cont.output);
        run(&ctx, &json!({"action": "clear"})).await;
        let end = run(&ctx, &json!({"action": "continue"})).await;
        assert!(end.output.starts_with("The program exited with code 0."), "{}", end.output);
        let stop = run(&ctx, &json!({"action": "stop"})).await;
        assert!(stop.output.starts_with("Debug session stopped."), "{}", stop.output);
        assert!(run(&ctx, &json!({"action": "stack"})).await.is_error);
    }

    #[tokio::test]
    async fn explains_missing_adapters_and_bad_input() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        std::fs::write(dir.path().join("x.unknownlang"), "").unwrap();
        let none = run(&ctx, &json!({"action": "launch", "program": "x.unknownlang"})).await;
        assert!(none.is_error && none.output.contains("No debug adapter"), "{}", none.output);
        std::fs::write(dir.path().join("main.rs"), "fn main() {}").unwrap();
        let rust = run(&ctx, &json!({"action": "launch", "program": "main.rs"})).await;
        assert!(rust.is_error && rust.output.contains("cargo build"), "{}", rust.output);
        assert!(run(&ctx, &json!({"action": "next"})).await.output.contains("No debug session"));
        assert!(parse_breakpoint(&ctx, "main.rs:x").is_err());
        assert_eq!(parse_breakpoint(&ctx, "main.rs:3 if n > 2").unwrap().2.as_deref(), Some("n > 2"));
    }
}
