//! `Repl`: persistent Python and Node sessions. Variables, imports and
//! loaded data survive between calls, so the agent can load a dataset once
//! and probe it many times, or keep a client object alive, instead of
//! re-running a script from scratch each time.
//!
//! Each session is the user's own interpreter (a workspace `.venv` first)
//! running a small driver that reads JSON requests on stdin and answers on
//! stdout behind a per-session token. It runs under the same sandbox as
//! Bash when one is on, and every call is checked as the equivalent
//! `python3 -c` / `node -e` command.

use super::registry::{self, Access};
use super::{ToolContext, ToolOutcome};
use crate::provider::ToolDef;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};


const PYTHON_DRIVER: &str = r#"
import ast, asyncio, base64, builtins, inspect, io, json, linecache, os, sys, traceback
TOKEN = os.environ.pop("MECCHA_REPL_TOKEN")
OUT = sys.stdout
ns = {"__name__": "__main__", "__builtins__": builtins}
loop = asyncio.new_event_loop()
def reply(obj):
    OUT.write("\n" + TOKEN + json.dumps(obj) + "\n")
    OUT.flush()
def figures():
    plt = sys.modules.get("matplotlib.pyplot")
    if plt is None:
        return []
    shots = []
    try:
        for num in plt.get_fignums():
            buf = io.BytesIO()
            plt.figure(num).savefig(buf, format="png", dpi=90, bbox_inches="tight")
            shots.append(base64.b64encode(buf.getvalue()).decode())
        plt.close("all")
    except Exception:
        pass
    return shots
reply({"ready": True, "version": sys.version.split()[0]})
count = 0
for raw in sys.stdin:
    try:
        req = json.loads(raw)
    except Exception:
        continue
    count += 1
    name = "<cell %d>" % count
    code = req.get("code", "")
    linecache.cache[name] = (len(code), None, code.splitlines(True), name)
    out, err = io.StringIO(), io.StringIO()
    sys.stdout, sys.stderr = out, err
    result, error = None, None
    try:
        flags = getattr(ast, "PyCF_ALLOW_TOP_LEVEL_AWAIT", 0)
        tree = compile(code, name, "exec", flags=ast.PyCF_ONLY_AST | flags)
        last = None
        if tree.body and isinstance(tree.body[-1], ast.Expr):
            last = ast.Expression(tree.body.pop().value)
        for part, mode in ((tree, "exec"), (last, "eval")):
            if part is None:
                continue
            value = eval(compile(part, name, mode, flags=flags), ns)
            if inspect.iscoroutine(value):
                value = loop.run_until_complete(value)
            if mode == "eval" and value is not None:
                ns["_"] = value
                result = repr(value)
    except BaseException as e:
        if isinstance(e, SystemExit):
            sys.stdout, sys.stderr = sys.__stdout__, sys.__stderr__
            reply({"id": req.get("id"), "stdout": out.getvalue(), "stderr": err.getvalue(), "error": "SystemExit: the session ended", "exited": True})
            break
        tb = traceback.TracebackException.from_exception(e)
        tb.stack = traceback.StackSummary.from_list([f for f in tb.stack if f.filename.startswith("<cell")])
        error = "".join(tb.format()).rstrip()
    finally:
        sys.stdout, sys.stderr = sys.__stdout__, sys.__stderr__
    reply({"id": req.get("id"), "stdout": out.getvalue(), "stderr": err.getvalue(), "result": result, "error": error, "images": figures()})
"#;

const NODE_DRIVER: &str = r#"
const vm = require("vm"), util = require("util"), readline = require("readline");
const TOKEN = process.env.MECCHA_REPL_TOKEN; delete process.env.MECCHA_REPL_TOKEN;
const realWrite = process.stdout.write.bind(process.stdout);
const reply = (o) => realWrite("\n" + TOKEN + JSON.stringify(o) + "\n");
globalThis.require = require("module").createRequire(process.cwd() + "/");
let out = null;
process.stdout.write = (c, ...a) => { if (out) { out.stdout += String(c); return true; } return realWrite(c, ...a); };
const errWrite = process.stderr.write.bind(process.stderr);
process.stderr.write = (c, ...a) => { if (out) { out.stderr += String(c); return true; } return errWrite(c, ...a); };
const show = (v) => typeof v === "string" ? util.inspect(v) : util.inspect(v, { depth: 4, maxArrayLength: 100, breakLength: 100 });
const trim = (e) => {
  if (!(e instanceof Error)) return "Uncaught " + show(e);
  const lines = String(e.stack || e).split("\n").filter((l) => !/node:internal|\[eval\]|driver/.test(l) || /<cell/.test(l));
  return lines.join("\n");
};
reply({ ready: true, version: process.version });
let count = 0;
let queue = Promise.resolve();
readline.createInterface({ input: process.stdin }).on("line", (raw) => {
  queue = queue.then(async () => {
    let req; try { req = JSON.parse(raw); } catch (_) { return; }
    count += 1;
    const filename = `<cell ${count}>`;
    out = { stdout: "", stderr: "" };
    let result = null, error = null;
    try {
      let value;
      try {
        value = vm.runInThisContext(req.code, { filename });
      } catch (e) {
        if (e instanceof SyntaxError && /await/.test(e.message)) {
          value = vm.runInThisContext(`(async () => {\n${req.code}\n})()`, { filename });
        } else throw e;
      }
      if (value && typeof value.then === "function") value = await value;
      if (value !== undefined) { globalThis._ = value; result = show(value); }
    } catch (e) { error = trim(e); }
    const done = out; out = null;
    reply({ id: req.id, stdout: done.stdout, stderr: done.stderr, result, error, images: [] });
  });
});
"#;

enum Out {
    Stray(String),
    Reply(Value),
}

struct Session {
    id: String,
    owner: String,
    language: String,
    name: String,
    interpreter: String,
    version: Mutex<String>,
    pid: Option<u32>,
    pgid: Option<i32>,
    child: tokio::sync::Mutex<tokio::process::Child>,
    stdin: tokio::sync::Mutex<tokio::process::ChildStdin>,
    output: tokio::sync::Mutex<UnboundedReceiver<Out>>,
    stderr: Arc<Mutex<String>>,
    next: Mutex<u64>,
    last_used: Mutex<Instant>,
    sandbox: Option<String>,
}

static SESSIONS: Mutex<Vec<Arc<Session>>> = Mutex::new(Vec::new());

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "Repl",
        "Run code in a persistent Python or Node session: variables, imports and loaded data stay between calls, so you can load a dataset or start a client once and keep probing it. Python uses the workspace's .venv when there is one; the value of a final expression is shown (like a notebook), tracebacks are trimmed to your code, and matplotlib figures come back as an image. Node shares one global scope between calls (`var` or globalThis for values you redefine; with top-level await, declarations stay local). Each call is checked like the equivalent `python3 -c` / `node -e` command. action exec (default) runs code; restart clears a session; list shows sessions; stop ends one. For one-off scripts use Bash.",
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["exec", "restart", "list", "stop"], "description": "Default exec."},
                "language": {"type": "string", "enum": ["python", "node"], "description": "Default python."},
                "code": {"type": "string", "description": "exec: the code to run."},
                "session": {"type": "string", "description": "Session name, to keep several apart (default \"default\")."},
                "timeout_ms": {"type": "integer", "minimum": 1000, "description": "Interrupt the code after this long (default 120000). The session survives an interrupt when the code stops cleanly."},
                "description": {"type": "string", "description": "What the code does, in a few words."}
            }
        }),
    )
}

fn str_of<'a>(input: &'a Value, key: &str) -> &'a str {
    input.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

fn language_of(input: &Value) -> Result<&'static str, String> {
    match str_of(input, "language").trim().to_ascii_lowercase().as_str() {
        "" | "python" | "py" | "python3" => Ok("python"),
        "node" | "js" | "javascript" | "nodejs" => Ok("node"),
        other => Err(format!("Repl runs python or node, not '{other}'.")),
    }
}

/// The session a call is for.
fn name_of(input: &Value) -> &str {
    match str_of(input, "session").trim() {
        "" => "default",
        name => name,
    }
}

/// `text` as one POSIX shell word.
fn shell_quote(text: &str) -> String {
    if !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:,+@%".contains(c)) {
        return text.to_string();
    }
    format!("'{}'", text.replace('\'', "'\\''"))
}

pub fn access(input: &Value) -> Access {
    let action = str_of(input, "action");
    if !(action.is_empty() || action == "exec") {
        return Access::ReadOnly;
    }
    let code = str_of(input, "code");
    let command = match language_of(input) {
        Ok("node") => format!("node -e {}", shell_quote(code)),
        _ => format!("python3 -c {}", shell_quote(code)),
    };
    let mut probe = json!({"command": command});
    if let Some(flag) = input.get("sandbox") {
        probe["sandbox"] = flag.clone();
    }
    // Code sent to a session that began outside the sandbox runs there.
    if SESSIONS.lock().unwrap().iter().any(|s| s.sandbox.is_none() && s.name == name_of(input) && language_of(input).is_ok_and(|l| s.language == l)) {
        probe["sandbox"] = json!(false);
    }
    Access::Like("Bash".to_string(), probe)
}

pub fn stop(id: &str) -> Option<String> {
    let session = SESSIONS.lock().unwrap().iter().find(|s| s.id == id).cloned()?;
    end(&session);
    Some(format!("Stopped {} session '{}' ({id}).", session.language, session.name))
}

fn end(session: &Session) {
    if let Some(pgid) = session.pgid {
        super::shell::stop_group(pgid);
    }
    #[cfg(unix)]
    if let Some(pid) = session.pid {
        unsafe {
            libc::kill(pid as i32, libc::SIGKILL);
        }
    }
    SESSIONS.lock().unwrap().retain(|s| s.id != session.id);
}

fn find(owner: &str, language: &str, name: &str) -> Option<Arc<Session>> {
    SESSIONS.lock().unwrap().iter().find(|s| s.owner == owner && s.language == language && s.name == name).cloned()
}

/// The interpreter for `language`: a workspace virtualenv first.
fn interpreter(ctx: &ToolContext, language: &str) -> Option<String> {
    if language == "node" {
        return super::sandbox::which(if cfg!(windows) { "node.exe" } else { "node" }).map(|p| p.to_string_lossy().to_string());
    }
    let venv_bin = if cfg!(windows) { "Scripts/python.exe" } else { "bin/python" };
    let mut candidates: Vec<std::path::PathBuf> = [".venv", "venv"].iter().map(|d| ctx.cwd.join(d).join(venv_bin)).collect();
    if let Some(active) = std::env::var_os("VIRTUAL_ENV") {
        candidates.push(std::path::PathBuf::from(active).join(venv_bin));
    }
    if let Some(found) = candidates.into_iter().find(|p| p.is_file()) {
        return Some(found.to_string_lossy().to_string());
    }
    ["python3", "python"].iter().find_map(|p| super::sandbox::which(p)).map(|p| p.to_string_lossy().to_string())
}

async fn start(ctx: &ToolContext, language: &str, name: &str, input: &Value) -> Result<Arc<Session>, String> {
    let open = SESSIONS.lock().unwrap().iter().filter(|s| s.owner == ctx.session_id).count();
    super::room_for_one_more(open).map_err(|why| format!("{why}; stop a Repl session first (action=list shows them)."))?;
    let exe = interpreter(ctx, language).ok_or_else(|| format!("No {language} interpreter found on PATH. Install it, or use Bash."))?;
    let argv: Vec<String> = if language == "node" { vec![exe.clone(), "-e".into(), NODE_DRIVER.into()] } else { vec![exe.clone(), "-u".into(), "-c".into(), PYTHON_DRIVER.into()] };
    let (wrapped, _) = super::sandbox::wrap_for(ctx, &argv, input, super::sandbox::Tty::No);
    let token = format!("\u{1e}MECCHA-REPL-{}\u{1f}", uuid::Uuid::new_v4().simple());
    let mut cmd = tokio::process::Command::new(&wrapped.program);
    cmd.args(&wrapped.args)
        .current_dir(&ctx.cwd)
        .env("MECCHA_REPL_TOKEN", &token)
        .env("MECCHA", "1")
        .envs(super::stops::env(ctx, ""))
        .env("PYTHONUNBUFFERED", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("MPLBACKEND", "Agg")
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in &wrapped.env {
        cmd.env(k, v);
    }
    #[cfg(unix)]
    {
        cmd.process_group(0);
        // A program started in the background by a script inherits an ignored
        // SIGINT, and an interpreter that inherits it can never be
        // interrupted. SAFETY: `signal` is async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                libc::signal(libc::SIGINT, libc::SIG_DFL);
                Ok(())
            });
        }
    }
    let mut child = cmd.spawn().map_err(|e| format!("Could not start {exe}: {e}"))?;
    let pid = child.id();
    let pgid = super::shell::register_group(pid);
    let stdin = child.stdin.take().ok_or("no stdin")?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let stderr_pipe = child.stderr.take().ok_or("no stderr")?;
    let (tx, rx) = unbounded_channel::<Out>();
    let tok = token.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            match line.find(&tok) {
                Some(at) => {
                    if at > 0 {
                        let _ = tx.send(Out::Stray(line[..at].to_string()));
                    }
                    if let Ok(v) = serde_json::from_str::<Value>(&line[at + tok.len()..]) {
                        let _ = tx.send(Out::Reply(v));
                    }
                }
                None if line.is_empty() => {}
                None => {
                    let _ = tx.send(Out::Stray(line));
                }
            }
        }
    });
    let stderr = Arc::new(Mutex::new(String::new()));
    let sink = stderr.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr_pipe).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let mut s = sink.lock().unwrap();
            if s.len() < 200_000 {
                s.push_str(&line);
                s.push('\n');
            }
        }
    });
    let session = Arc::new(Session {
        id: registry::next_id("repl"),
        owner: ctx.session_id.clone(),
        language: language.to_string(),
        name: name.to_string(),
        interpreter: exe,
        version: Mutex::new(String::new()),
        pid,
        pgid,
        child: tokio::sync::Mutex::new(child),
        stdin: tokio::sync::Mutex::new(stdin),
        output: tokio::sync::Mutex::new(rx),
        stderr,
        next: Mutex::new(0),
        last_used: Mutex::new(Instant::now()),
        sandbox: wrapped.label.clone(),
    });
    // Wait for the driver's hello.
    let ready = {
        let mut rx = session.output.lock().await;
        tokio::time::timeout(Duration::from_secs(30), async {
            while let Some(out) = rx.recv().await {
                if let Out::Reply(v) = out {
                    if v.get("ready").is_some() {
                        return Some(v);
                    }
                }
            }
            None
        })
        .await
        .ok()
        .flatten()
    };
    match ready {
        Some(v) => {
            *session.version.lock().unwrap() = v.get("version").and_then(|v| v.as_str()).unwrap_or("").to_string();
            SESSIONS.lock().unwrap().push(session.clone());
            Ok(session)
        }
        None => {
            let err = session.stderr.lock().unwrap().clone();
            end(&session);
            Err(format!("The {language} session did not start.{}", if err.trim().is_empty() { String::new() } else { format!("\n{}", super::truncate_text(err.trim(), 4_000)) }))
        }
    }
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(run_unboxed(ctx, input))
}

async fn run_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let action = match str_of(input, "action") {
        "" => "exec",
        other => other,
    };
    if action == "list" {
        let mine: Vec<Arc<Session>> = SESSIONS.lock().unwrap().iter().filter(|s| s.owner == ctx.session_id).cloned().collect();
        if mine.is_empty() {
            return ToolOutcome::ok("No Repl sessions.");
        }
        let lines: Vec<String> = mine.iter().map(|s| format!("- {} {} '{}' ({} {}), idle {}s", s.id, s.language, s.name, s.interpreter, s.version.lock().unwrap(), s.last_used.lock().unwrap().elapsed().as_secs())).collect();
        return ToolOutcome::ok(format!("Repl sessions:\n{}", lines.join("\n")));
    }
    let language = match language_of(input) {
        Ok(l) => l,
        Err(e) => return ToolOutcome::err(e),
    };
    let name = match str_of(input, "session").trim() {
        "" => "default",
        n => n,
    };
    match action {
        "stop" => match find(&ctx.session_id, language, name) {
            Some(s) => {
                end(&s);
                ToolOutcome::ok(format!("Stopped the {language} session '{name}'."))
            }
            None => ToolOutcome::err(format!("No {language} session '{name}'.")),
        },
        "restart" => {
            if let Some(s) = find(&ctx.session_id, language, name) {
                end(&s);
            }
            match start(ctx, language, name, input).await {
                Ok(s) => ToolOutcome::ok(format!("Restarted the {language} session '{name}' ({} {}); its state is cleared.", s.interpreter, s.version.lock().unwrap())),
                Err(e) => ToolOutcome::err(e),
            }
        }
        "exec" => {
            let code = str_of(input, "code");
            if code.trim().is_empty() {
                return ToolOutcome::err("Repl exec needs `code`.");
            }
            let (session, fresh) = match find(&ctx.session_id, language, name) {
                Some(s) => (s, false),
                None => match start(ctx, language, name, input).await {
                    Ok(s) => (s, true),
                    Err(e) => return ToolOutcome::err(e),
                },
            };
            let timeout = Duration::from_millis(input.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(120_000).clamp(1_000, super::LONGEST_WAIT * 1_000));
            exec(&session, code, timeout, fresh).await
        }
        other => ToolOutcome::err(format!("Unknown Repl action '{other}'. Use exec, restart, list or stop.")),
    }
}

async fn exec(session: &Arc<Session>, code: &str, timeout: Duration, fresh: bool) -> ToolOutcome {
    *session.last_used.lock().unwrap() = Instant::now();
    let id = {
        let mut n = session.next.lock().unwrap();
        *n += 1;
        *n
    };
    let mut rx = session.output.lock().await;
    // Stale output from a previous interrupted call.
    while rx.try_recv().is_ok() {}
    session.stderr.lock().unwrap().clear();
    {
        let mut stdin = session.stdin.lock().await;
        let line = format!("{}\n", json!({"id": id, "code": code}));
        if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
            drop(rx);
            end(session);
            return ToolOutcome::err(format!("The {} session '{}' has exited; its state is lost. Run again to start a new one.", session.language, session.name));
        }
    }
    let mut stray: Vec<String> = Vec::new();
    let mut interrupted = false;
    let deadline = tokio::time::Instant::now() + timeout;
    let reply = loop {
        let wait = tokio::time::timeout_at(if interrupted { deadline + Duration::from_secs(5) } else { deadline }, rx.recv()).await;
        match wait {
            Ok(Some(Out::Stray(line))) => stray.push(line),
            Ok(Some(Out::Reply(v))) if v.get("id").and_then(|i| i.as_u64()) == Some(id) => break Some(v),
            Ok(Some(Out::Reply(_))) => {}
            Ok(None) => break None,
            Err(_) if !interrupted => {
                interrupted = true;
                #[cfg(unix)]
                if let Some(pid) = session.pid {
                    unsafe {
                        libc::kill(pid as i32, libc::SIGINT);
                    }
                }
            }
            Err(_) => break None,
        }
    };
    drop(rx);
    let stderr = std::mem::take(&mut *session.stderr.lock().unwrap());
    let Some(reply) = reply else {
        let exited = session.child.lock().await.try_wait().ok().flatten();
        end(session);
        let why = if interrupted { format!("did not stop after an interrupt at {} s and was killed", timeout.as_secs()) } else { match exited { Some(st) => format!("exited ({st})"), None => "stopped answering".to_string() } };
        let mut out = format!("The {} session '{}' {why}; its state is lost.", session.language, session.name);
        let tail = [stray.join("\n"), stderr].join("\n");
        if !tail.trim().is_empty() {
            out.push_str(&format!("\nLast output:\n{}", super::truncate_text(tail.trim(), 4_000)));
        }
        return ToolOutcome::err(out);
    };
    let field = |k: &str| reply.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let mut parts: Vec<String> = Vec::new();
    if fresh {
        let mut head = format!("[started {} session '{}': {} {}", session.language, session.name, session.interpreter, session.version.lock().unwrap());
        if let Some(label) = &session.sandbox {
            head.push_str(&format!(" · sandbox: {label}"));
        }
        head.push(']');
        parts.push(head);
    }
    let mut stdout = field("stdout");
    if !stray.is_empty() {
        stdout = format!("{}{}", stray.join("\n") + "\n", stdout);
    }
    if !stdout.trim_end().is_empty() {
        parts.push(stdout.trim_end().to_string());
    }
    let err_text = [field("stderr"), stderr].concat();
    if !err_text.trim().is_empty() {
        parts.push(format!("[stderr]\n{}", err_text.trim_end()));
    }
    let result = field("result");
    if !result.is_empty() {
        parts.push(format!("Out: {result}"));
    }
    let error = field("error");
    if interrupted {
        parts.push(format!("[interrupted after {} s; the session's state is kept]", timeout.as_secs()));
    }
    if !error.is_empty() {
        parts.push(error.clone());
    }
    if reply.get("exited").and_then(|v| v.as_bool()) == Some(true) {
        end(session);
        parts.push("[the session ended]".into());
    }
    let images: Vec<String> = reply.get("images").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|i| i.as_str().map(str::to_string)).collect()).unwrap_or_default();
    let mut image = None;
    if let Some(first) = images.first() {
        let raw_len = first.len() / 4 * 3;
        let info = super::picture::info(first);
        match info {
            Some((media, w, h)) if raw_len <= super::fs_tools::MAX_IMAGE_BYTES && w.max(h) <= super::fs_tools::MAX_IMAGE_SIDE => {
                parts.push(format!("[figure {w}x{h} attached below{}]", if images.len() > 1 { format!("; {} more not shown — show one figure per call", images.len() - 1) } else { String::new() }));
                image = super::picture::decoded(first).map(|bytes| super::picture::block(&bytes, media, format!("{} figure", session.name), w, h));
            }
            _ => parts.push(format!("[{} figure(s) produced but too large to attach; save with savefig and Read the file]", images.len())),
        }
    }
    if parts.is_empty() {
        parts.push("(no output)".into());
    }
    ToolOutcome { output: parts.join("\n"), is_error: !error.is_empty(), image }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(dir: &std::path::Path, session: &str) -> ToolContext {
        let mut ctx = crate::tools::tests::test_context(dir);
        ctx.session_id = session.to_string();
        ctx
    }

    /// The agent puts a long result into a file and names it; a tool that
    /// cut it first would lose the rest for good.
    #[tokio::test]
    async fn a_long_result_leaves_the_tool_whole() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path(), "repl-long");
        if interpreter(&ctx, "python").is_none() {
            return;
        }
        let out = run(&ctx, &json!({"language": "python", "code": "for i in range(9000): print('row', i)"})).await;
        assert!(out.output.contains("row 0\n") && out.output.contains("row 4500\n") && out.output.contains("row 8999"), "{}", out.output.len());
    }

    #[tokio::test]
    async fn python_state_persists_and_errors_are_trimmed() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path(), "repl-py");
        let first = run(&ctx, &json!({"code": "import math\ndata = [1, 2, 3]\nprint('loaded', len(data))\nsum(data) * math.pi"})).await;
        assert!(!first.is_error, "{}", first.output);
        assert!(first.output.contains("[started python session 'default'") && first.output.contains("loaded 3") && first.output.contains("Out: 18.84"), "{}", first.output);
        let second = run(&ctx, &json!({"code": "data.append(10)\nlen(data), _ > 18"})).await;
        assert!(second.output.contains("Out: (4, True)") && !second.output.contains("[started"), "{}", second.output);
        let err = run(&ctx, &json!({"code": "def f():\n    return 1/0\nf()"})).await;
        assert!(err.is_error && err.output.contains("ZeroDivisionError") && err.output.contains("<cell 3>"), "{}", err.output);
        assert!(!err.output.contains("ast.py") && !err.output.contains("line 1, in <module>\n    import ast"), "driver frames are trimmed: {}", err.output);
        let still = run(&ctx, &json!({"code": "data[-1]"})).await;
        assert!(still.output.contains("Out: 10"), "{}", still.output);
        let listed = run(&ctx, &json!({"action": "list"})).await;
        assert!(listed.output.contains("python 'default'"), "{}", listed.output);
        let restarted = run(&ctx, &json!({"action": "restart"})).await;
        assert!(restarted.output.contains("cleared"), "{}", restarted.output);
        let gone = run(&ctx, &json!({"code": "data"})).await;
        assert!(gone.is_error && gone.output.contains("NameError"), "{}", gone.output);
        run(&ctx, &json!({"action": "stop"})).await;
    }

    #[tokio::test]
    async fn a_long_run_is_interrupted_and_the_session_survives() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path(), "repl-int");
        // As when a script started Meccha in the background.
        #[cfg(unix)]
        let before = unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
        run(&ctx, &json!({"code": "x = 41"})).await;
        #[cfg(unix)]
        unsafe {
            libc::signal(libc::SIGINT, before);
        }
        let slow = run(&ctx, &json!({"code": "import time\nwhile True: time.sleep(0.05)", "timeout_ms": 1000})).await;
        assert!(slow.is_error && slow.output.contains("KeyboardInterrupt") && slow.output.contains("interrupted after 1 s"), "{}", slow.output);
        let after = run(&ctx, &json!({"code": "x + 1"})).await;
        assert!(after.output.contains("Out: 42"), "{}", after.output);
        let exit = run(&ctx, &json!({"code": "import sys; sys.exit(0)"})).await;
        assert!(exit.output.contains("the session ended"), "{}", exit.output);
        assert!(find("repl-int", "python", "default").is_none());
    }

    #[tokio::test]
    async fn node_sessions_keep_globals_and_await_promises() {
        if super::super::sandbox::which("node").is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path(), "repl-node");
        let first = run(&ctx, &json!({"language": "node", "code": "var items = [3, 4]; console.log('ready'); items.length"})).await;
        assert!(!first.is_error, "{}", first.output);
        assert!(first.output.contains("ready") && first.output.contains("Out: 2"), "{}", first.output);
        let second = run(&ctx, &json!({"language": "node", "code": "const v = await Promise.resolve(items.reduce((a, b) => a + b)); return v * 2"})).await;
        assert!(second.output.contains("Out: 14"), "{}", second.output);
        let err = run(&ctx, &json!({"language": "node", "code": "nope.x"})).await;
        assert!(err.is_error && err.output.contains("ReferenceError"), "{}", err.output);
        run(&ctx, &json!({"language": "node", "action": "stop"})).await;
    }

    #[tokio::test]
    async fn matplotlib_figures_come_back_as_images() {
        let probe = std::process::Command::new("python3").args(["-c", "import matplotlib"]).output();
        if !probe.map(|o| o.status.success()).unwrap_or(false) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path(), "repl-plot");
        let out = run(&ctx, &json!({"code": "import matplotlib.pyplot as plt\nplt.plot([1, 3, 2])\nplt.title('t')", "timeout_ms": 60000})).await;
        assert!(!out.is_error, "{}", out.output);
        assert!(out.output.contains("attached below"), "{}", out.output);
        assert!(matches!(out.image, Some(crate::provider::Block::Image { ref media_type, .. }) if media_type == "image/png"));
        run(&ctx, &json!({"action": "stop"})).await;
    }

    #[test]
    fn calls_are_checked_as_the_equivalent_command() {
        match access(&json!({"code": "print(1)"})) {
            Access::Like(tool, input) => assert_eq!((tool.as_str(), input["command"].as_str().unwrap()), ("Bash", "python3 -c 'print(1)'")),
            _ => panic!(),
        }
        assert!(matches!(access(&json!({"action": "list"})), Access::ReadOnly));
        assert!(matches!(access(&json!({"language": "node", "code": "1"})), Access::Like(_, v) if v["command"] == "node -e 1"));
    }
}
