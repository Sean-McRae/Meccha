//! `Script` (code mode): a JavaScript program that calls Meccha tools and
//! returns only what the model needs, so a twenty-file survey, a loop over
//! grep hits or a filter over a large output costs one tool result instead
//! of twenty.
//!
//! The program runs in an embedded QuickJS engine (rquickjs) on its own
//! thread, with a memory limit and a deadline. Each tool function is
//! synchronous in JavaScript (`await` works too) and runs on the agent's
//! side through [`registry::guarded_call`]: the same hooks, permission
//! rules and approval prompts as a direct call. The engine has no file,
//! network or process access of its own.

use super::registry;
use super::{ToolContext, ToolOutcome};
use crate::provider::ToolDef;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What a script may log before the rest is dropped, for this machine's sake.
const LOG_ROOM: usize = 16 << 20;
const MEMORY_LIMIT: usize = 256 * 1024 * 1024;
/// Tools a script may not call: itself, and mode or context changes that
/// belong to the agent's own turn.
const BLOCKED: &[&str] = &["Script", "EnterPlanMode", "ExitPlanMode", "Handoff"];

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "Script",
        "Run a JavaScript program that calls tools and returns only what you need: loop over files, filter search hits, read many files and summarize, chain steps without a model call between each. Tool functions (synchronous; `await` also works): read(path, {offset, limit, pages}), readText(path) (content without line numbers), write(path, content), edit(path, old, new, {replace_all}), glob(pattern, {path}), grep(pattern, {path, glob, output_mode, '-i', '-n'}), bash(command, {timeout}), webFetch(url, prompt), webSearch(query), agent(prompt, {subagent_type, description}), call(toolName, input) for any other tool. Each returns the tool's text output and throws an Error when the tool fails. Every call goes through the same permission rules and approvals as a direct call. console.log prints; the value of the last expression (or `return` at top level is not allowed: use a final expression) is the result, JSON-formatted when it is an object. No require/import, filesystem or network except through these functions. Output is capped at 20,000 characters.",
        json!({
            "type": "object",
            "properties": {
                "code": {"type": "string", "description": "The JavaScript program. Top-level await is allowed."},
                "timeout_ms": {"type": "integer", "minimum": 1000, "description": "Deadline for the whole program, tool calls included (default 120000)."},
                "description": {"type": "string", "description": "What the script does, in a few words."}
            },
            "required": ["code"]
        }),
    )
}

/// The JavaScript side of the bridge.
const PRELUDE: &str = r#"
(() => {
  const native = globalThis.__meccha_call;
  const log = globalThis.__meccha_log;
  delete globalThis.__meccha_call;
  delete globalThis.__meccha_log;
  const tool = (name, input) => {
    const reply = JSON.parse(native(String(name), JSON.stringify(input === undefined ? {} : input)));
    if (reply.is_error) {
      const err = new Error(reply.output);
      err.tool = name;
      throw err;
    }
    return reply.output;
  };
  const show = (v) => typeof v === "string" ? v : (() => { try { return JSON.stringify(v); } catch (_) { return String(v); } })();
  const out = (prefix) => (...args) => log(prefix + args.map(show).join(" "));
  globalThis.console = { log: out(""), info: out(""), debug: out(""), warn: out("[warn] "), error: out("[error] ") };
  globalThis.print = globalThis.console.log;
  globalThis.call = (name, input) => tool(name, input);
  globalThis.read = (file_path, opts = {}) => tool("Read", { file_path, ...opts });
  globalThis.readText = (file_path) => {
    const text = tool("Read", { file_path, limit: 20000 });
    return text.split("\n").filter((l) => /^\s*\d+\t/.test(l)).map((l) => l.replace(/^\s*\d+\t/, "")).join("\n");
  };
  globalThis.write = (file_path, content) => tool("Write", { file_path, content: String(content) });
  globalThis.edit = (file_path, old_string, new_string, opts = {}) => tool("Edit", { file_path, old_string, new_string, ...opts });
  globalThis.glob = (pattern, opts = {}) => tool("Glob", { pattern, ...opts });
  globalThis.grep = (pattern, opts = {}) => tool("Grep", { pattern, ...opts });
  globalThis.bash = (command, opts = {}) => tool("Bash", { command, ...opts });
  globalThis.webFetch = (url, prompt = "Return the page's main content.") => tool("WebFetch", { url, prompt });
  globalThis.webSearch = (query, opts = {}) => tool("WebSearch", { query, ...opts });
  globalThis.agent = (prompt, opts = {}) => tool("Agent", { prompt, description: opts.description || String(prompt).slice(0, 40), ...opts });
  globalThis.__meccha_format = (v) => {
    if (v && typeof v === "object" && !Array.isArray(v) && Object.keys(v).length === 1 && "value" in v) v = v.value;
    if (v === undefined) return "";
    if (typeof v === "string") return v;
    try { return JSON.stringify(v, null, 2); } catch (_) { return String(v); }
  };
})();
"#;

enum Request {
    Call { name: String, input: String, reply: tokio::sync::oneshot::Sender<String> },
    Log(String),
}

struct Finished {
    result: Result<String, String>,
    calls: Vec<String>,
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(run_unboxed(ctx, input))
}

async fn run_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(code) = input.get("code").and_then(|v| v.as_str()).filter(|c| !c.trim().is_empty()) else {
        return ToolOutcome::err("Script needs `code`: a JavaScript program.");
    };
    let timeout = Duration::from_millis(input.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(120_000).clamp(1_000, super::LONGEST_WAIT * 1_000));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Request>();
    let (done_tx, mut done_rx) = tokio::sync::oneshot::channel::<Finished>();
    let cancelled = Arc::new(AtomicBool::new(false));
    // Dropped with this future (the turn was interrupted): the engine stops.
    struct Cancel(Arc<AtomicBool>);
    impl Drop for Cancel {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let _cancel = Cancel(cancelled.clone());
    let code = code.to_string();
    let deadline = Instant::now() + timeout;
    let spawned = std::thread::Builder::new().name("meccha-script".into()).stack_size(16 * 1024 * 1024).spawn(move || {
        let finished = run_js(&code, tx, deadline, timeout, cancelled);
        let _ = done_tx.send(finished);
    });
    if let Err(err) = spawned {
        return ToolOutcome::err(format!("Could not start the script engine: {err}"));
    }
    let mut logs: Vec<String> = Vec::new();
    let mut log_len = 0usize;
    let finished = loop {
        tokio::select! {
            request = rx.recv() => match request {
                Some(Request::Call { name, input, reply }) => {
                    let out = if BLOCKED.contains(&name.as_str()) {
                        json!({"output": format!("{name} cannot be called from a Script."), "is_error": true})
                    } else {
                        match serde_json::from_str::<Value>(&input) {
                            Ok(value) => {
                                let outcome = registry::guarded_call(ctx, &name, &value).await;
                                json!({"output": outcome.output, "is_error": outcome.is_error})
                            }
                            Err(err) => json!({"output": format!("bad input for {name}: {err}"), "is_error": true}),
                        }
                    };
                    let _ = reply.send(out.to_string());
                }
                Some(Request::Log(line)) if log_len <= LOG_ROOM => {
                    log_len += line.len() + 1;
                    logs.push(line);
                    if log_len > LOG_ROOM {
                        logs.push(format!("[the log is full at {} MB; write the rest to a file]", LOG_ROOM >> 20));
                    }
                }
                Some(Request::Log(_)) | None => {}
            },
            finished = &mut done_rx => break finished.ok(),
        }
    };
    // Lines logged just before the end.
    while let Ok(Request::Log(line)) = rx.try_recv() {
        logs.push(line);
    }
    let Some(finished) = finished else {
        return ToolOutcome::err("The script engine stopped unexpectedly.");
    };
    let mut out = String::new();
    if !logs.is_empty() {
        out.push_str(&logs.join("\n"));
    }
    let (result, is_error) = match finished.result {
        Ok(value) => (value, false),
        Err(err) => (err, true),
    };
    if !result.is_empty() {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        if is_error {
            out.push_str("Script error: ");
        } else if !logs.is_empty() {
            out.push_str("Result:\n");
        }
        out.push_str(&result);
    }
    if out.is_empty() {
        out = "(the script printed nothing and its last expression had no value)".to_string();
    }
    if !finished.calls.is_empty() {
        let mut counts: Vec<(String, usize)> = Vec::new();
        for name in &finished.calls {
            match counts.iter_mut().find(|(n, _)| n == name) {
                Some((_, c)) => *c += 1,
                None => counts.push((name.clone(), 1)),
            }
        }
        let summary: Vec<String> = counts.iter().map(|(n, c)| if *c == 1 { n.clone() } else { format!("{n} ×{c}") }).collect();
        out.push_str(&format!("\n[{} tool call{}: {}]", finished.calls.len(), if finished.calls.len() == 1 { "" } else { "s" }, summary.join(", ")));
    }
    if is_error {
        ToolOutcome::err(out)
    } else {
        ToolOutcome::ok(out)
    }
}

fn run_js(code: &str, tx: tokio::sync::mpsc::UnboundedSender<Request>, deadline: Instant, timeout: Duration, cancelled: Arc<AtomicBool>) -> Finished {
    use rquickjs::{CatchResultExt, Context, Function, Runtime};
    let calls = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let fail = |msg: String, calls: &Arc<std::sync::Mutex<Vec<String>>>| Finished { result: Err(msg), calls: calls.lock().unwrap().clone() };
    let runtime = match Runtime::new() {
        Ok(r) => r,
        Err(err) => return fail(format!("could not start QuickJS: {err}"), &calls),
    };
    runtime.set_memory_limit(MEMORY_LIMIT);
    runtime.set_max_stack_size(4 * 1024 * 1024);
    let timed_out = Arc::new(AtomicBool::new(false));
    {
        let timed_out = timed_out.clone();
        let cancelled = cancelled.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || {
            if Instant::now() >= deadline {
                timed_out.store(true, Ordering::SeqCst);
                return true;
            }
            cancelled.load(Ordering::SeqCst)
        })));
    }
    let context = match Context::full(&runtime) {
        Ok(c) => c,
        Err(err) => return fail(format!("could not start QuickJS: {err}"), &calls),
    };
    let result: Result<String, String> = context.with(|ctx| {
        let globals = ctx.globals();
        let call_tx = tx.clone();
        let call_log = calls.clone();
        let cancelled_call = cancelled.clone();
        let native = Function::new(ctx.clone(), move |name: String, input: String| -> String {
            if cancelled_call.load(Ordering::SeqCst) || Instant::now() >= deadline {
                return json!({"output": "the script was stopped", "is_error": true}).to_string();
            }
            call_log.lock().unwrap().push(name.clone());
            let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
            if call_tx.send(Request::Call { name, input, reply: reply_tx }).is_err() {
                return json!({"output": "the agent is gone", "is_error": true}).to_string();
            }
            reply_rx.blocking_recv().unwrap_or_else(|_| json!({"output": "the agent is gone", "is_error": true}).to_string())
        })
        .map_err(|e| e.to_string())?;
        globals.set("__meccha_call", native).map_err(|e| e.to_string())?;
        let log_tx = tx.clone();
        let log = Function::new(ctx.clone(), move |line: String| {
            let _ = log_tx.send(Request::Log(line));
        })
        .map_err(|e| e.to_string())?;
        globals.set("__meccha_log", log).map_err(|e| e.to_string())?;
        ctx.eval::<(), _>(PRELUDE).catch(&ctx).map_err(|e| format!("prelude: {e}"))?;
        let promise = ctx.eval_promise(code).catch(&ctx).map_err(|e| e.to_string())?;
        // `finish` runs the job queue until the promise settles.
        let value: rquickjs::Value = match promise.finish::<rquickjs::Value>() {
            Ok(v) => v,
            Err(rquickjs::Error::WouldBlock) => {
                // No timers or events here: nothing could ever settle it.
                return Err("the script awaited a promise that can never resolve (there are no timers or events; tool functions return their results directly)".to_string());
            }
            Err(err) => {
                let caught = rquickjs::CaughtError::from_error(&ctx, err);
                return Err(caught.to_string());
            }
        };
        let format: Function = globals.get("__meccha_format").map_err(|e| e.to_string())?;
        format.call::<_, String>((value,)).catch(&ctx).map_err(|e| e.to_string())
    });
    let result = match result {
        Err(_) if timed_out.load(Ordering::SeqCst) => Err(format!("the script ran past its deadline ({:.1} s) and was stopped; raise timeout_ms or do less per script", timeout.as_secs_f64())),
        Err(_) if cancelled.load(Ordering::SeqCst) => Err("the script was interrupted".to_string()),
        other => other,
    };
    let calls = calls.lock().unwrap().clone();
    Finished { result, calls }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_server::{MockServer, Reply};

    fn ctx(dir: &std::path::Path) -> ToolContext {
        crate::tools::tests::test_context(dir)
    }

    #[tokio::test]
    async fn a_script_reads_greps_and_returns_only_its_answer() {
        let dir = tempfile::tempdir().unwrap();
        for (name, body) in [("a.rs", "fn alpha() {}\n// TODO one\n"), ("b.rs", "fn beta() {}\n"), ("c.rs", "// TODO two\n// TODO three\n")] {
            std::fs::write(dir.path().join(name), body).unwrap();
        }
        let code = r#"
            const files = glob("*.rs").split("\n").filter(f => f.endsWith(".rs"));
            const counts = {};
            for (const f of files) {
              const text = readText(f);
              counts[f.split("/").pop()] = (text.match(/TODO/g) || []).length;
            }
            console.log("scanned", files.length, "files");
            counts
        "#;
        let out = run(&ctx(dir.path()), &json!({"code": code})).await;
        assert!(!out.is_error, "{}", out.output);
        assert!(out.output.contains("scanned 3 files"), "{}", out.output);
        assert!(out.output.contains("\"a.rs\": 1") && out.output.contains("\"c.rs\": 2") && out.output.contains("\"b.rs\": 0"), "{}", out.output);
        assert!(out.output.contains("[4 tool calls: Glob, Read ×3]"), "{}", out.output);
    }

    #[tokio::test]
    async fn tool_errors_throw_and_top_level_await_works() {
        let dir = tempfile::tempdir().unwrap();
        let code = r#"
            let msg;
            try { await read("missing.txt"); } catch (e) { msg = "caught: " + e.message.split(".")[0]; }
            write("out.txt", "made by a script");
            [msg, readText("out.txt")]
        "#;
        let out = run(&ctx(dir.path()), &json!({"code": code})).await;
        assert!(!out.is_error, "{}", out.output);
        assert!(out.output.contains("caught:") && out.output.contains("made by a script"), "{}", out.output);
        assert_eq!(std::fs::read_to_string(dir.path().join("out.txt")).unwrap(), "made by a script");
    }

    #[tokio::test]
    async fn errors_loops_and_blocked_tools_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let thrown = run(&ctx(dir.path()), &json!({"code": "throw new Error('boom')"})).await;
        assert!(thrown.is_error && thrown.output.contains("boom"), "{}", thrown.output);
        let syntax = run(&ctx(dir.path()), &json!({"code": "let = ;"})).await;
        assert!(syntax.is_error && syntax.output.contains("eval_script:1"), "{}", syntax.output);
        let started = Instant::now();
        let spin = run(&ctx(dir.path()), &json!({"code": "while (true) {}", "timeout_ms": 1000})).await;
        assert!(spin.is_error && spin.output.contains("deadline"), "{}", spin.output);
        assert!(started.elapsed() < Duration::from_secs(60));
        let nested = run(&ctx(dir.path()), &json!({"code": "call('Script', {code: '1'})"})).await;
        assert!(nested.is_error && nested.output.contains("cannot be called from a Script"), "{}", nested.output);
        let never = run(&ctx(dir.path()), &json!({"code": "await new Promise(() => {})"})).await;
        assert!(never.is_error && never.output.contains("never resolve"), "{}", never.output);
    }

    /// Inner calls go through the permission engine: in a mode that asks,
    /// with no one to ask, a write is refused and the script sees the error.
    #[tokio::test]
    async fn inner_calls_get_the_same_permission_checks() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = ctx(dir.path());
        ctx.permissions = std::sync::Arc::new(crate::permissions::PermissionEngine::new(dir.path().to_path_buf(), vec![], crate::config::PermissionMode::Default, false, &Default::default(), &[], &[]));
        ctx.interactive = false;
        let out = run(&ctx, &json!({"code": "try { bash('touch x.txt'); 'ran' } catch (e) { 'refused: ' + e.message }"})).await;
        assert!(out.output.contains("refused") && out.output.contains("ermission"), "{}", out.output);
        assert!(!dir.path().join("x.txt").exists());
    }

    /// A model run where code mode is on for the model: Script is in the
    /// tool list up front and its result reaches the model.
    #[tokio::test]
    async fn code_mode_offers_script_up_front_for_the_model_profile() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("n.txt"), "3\n4\n").unwrap();
        let server = MockServer::start(vec![
            Reply::Tool { name: "Script".into(), input: json!({"code": "readText('n.txt').split('\\n').map(Number).reduce((a, b) => a + b, 0)"}) },
            Reply::Text("the sum is 7".into()),
        ])
        .await;
        let mut runtime = crate::tools::tests::test_runtime(dir.path(), &server.url, 100_000, 10);
        std::sync::Arc::get_mut(&mut runtime).unwrap().loaded.settings.tools.models.insert("*".into(), registry::ToolProfile { script_mode: Some(true), ..Default::default() });
        let mut agent = crate::agent::test_agent(runtime, dir.path(), "script-code-mode");
        let result = agent.run_turn("add the numbers in n.txt", &None).await;
        assert_eq!(result.result, "the sum is 7");
        let bodies = server.bodies.lock().unwrap();
        let first = bodies.first().unwrap().to_string();
        assert!(first.contains("\"name\":\"Script\""), "Script is offered up front");
        assert!(bodies.last().unwrap().to_string().contains("\"content\":\"7"), "{}", bodies.last().unwrap());
    }
}
