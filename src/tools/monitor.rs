//! `Monitor`: lines from a command, a growing file, file changes, a socket
//! or a background Bash task, pushed to the agent as `<monitor-event>`
//! messages instead of the agent polling for them.
//!
//! The call returns at once with a monitor id. Matching lines are batched
//! until a burst is over (or for `coalesce_ms`) and delivered before the
//! agent's next model call, the way `<agent-report>` messages are; what comes
//! until then joins them. With `cut_in` they end a thought that was begun
//! without them: the agent decides anew, knowing them. With `until`, the watch ends on the
//! first matching line and the agent's turn stays open until then (or the
//! timeout), so "start the server, tell me when it listens" takes no
//! polling turns at all.

use meccha_sys::proc::SpawnGroup as _;
use super::registry::{self, Access};
use super::{ToolContext, ToolOutcome};
use crate::provider::ToolDef;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

/// Lines closer together than this are one burst, which is told as a whole,
/// but not held back longer than `BURST`.
const PAUSE: Duration = Duration::from_millis(20);
const BURST: Duration = Duration::from_millis(500);
/// How often what tells nobody of its changes is looked at.
const LOOK: Duration = Duration::from_millis(25);

struct Monitor {
    id: String,
    owner: String,
    source: String,
    has_until: bool,
    done: AtomicBool,
    tasks: Mutex<Vec<tokio::task::AbortHandle>>,
    pgid: Mutex<Option<i32>>,
}

static MONITORS: Mutex<Vec<Arc<Monitor>>> = Mutex::new(Vec::new());

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "Monitor",
        "Watch something and get its lines pushed to you as <monitor-event id=…> messages, instead of polling with BashOutput or sleep. Sources (give one): command (run a shell command and stream its stdout/stderr), file (tail a log file from its current end), watch (a path or glob: report files created, modified or removed), socket (tcp://host:port or unix:/path: stream received lines), task_id (stream a background Bash task's new output). filter keeps only matching lines (regex); until (regex) ends the watch at its first match, e.g. until \"listening on|error\" for a dev server, and keeps your turn open until it matches or timeout_ms passes. Returns a monitor id at once; TaskStop with that id cancels.",
        json!({
            "type": "object",
            "properties": {
                "command": {"type": "string", "description": "Shell command to run and stream (it runs under the same rules as Bash)."},
                "file": {"type": "string", "description": "A file to tail from its current end."},
                "watch": {"type": "string", "description": "A path or glob (src/**/*.rs) whose file changes are reported."},
                "socket": {"type": "string", "description": "tcp://host:port or unix:/path to read lines from."},
                "task_id": {"type": "string", "description": "A background Bash task id (bg_N) whose new output is streamed."},
                "filter": {"type": "string", "description": "Regex: only lines matching it are delivered."},
                "until": {"type": "string", "description": "Regex: stop at the first matching line (delivered) and keep the turn open until then."},
                "timeout_ms": {"type": "integer", "minimum": 1000, "description": "Deadline for the watch (default 300000 = 5 min; as long as you need)."},
                "max_events": {"type": "integer", "minimum": 1, "description": "Stop after this many lines are delivered (default 50)."},
                "coalesce_ms": {"type": "integer", "minimum": 0, "maximum": 60000, "description": "Batch lines arriving within this long into one message (default: until a burst is over)."},
                "cut_in": {"type": "boolean", "description": "Tell me at once, even in the middle of a thought, which is then begun anew."},
                "description": {"type": "string", "description": "What the watch is for."}
            }
        }),
    )
}

/// A command source runs as Bash would; the other sources only read.
pub fn access(input: &Value) -> Access {
    match input.get("command").and_then(|v| v.as_str()) {
        Some(command) if !command.trim().is_empty() => Access::Like("Bash".to_string(), json!({"command": command})),
        _ => Access::ReadOnly,
    }
}

/// Whether `session` has a monitor with `until` still waiting.
pub fn pending_until(session: &str) -> bool {
    MONITORS.lock().unwrap().iter().any(|m| m.owner == session && m.has_until && !m.done.load(Ordering::SeqCst))
}

pub fn stop(id: &str) -> Option<String> {
    let monitor = MONITORS.lock().unwrap().iter().find(|m| m.id == id).cloned()?;
    finish(&monitor);
    Some(format!("Stopped monitor {id} ({}).", monitor.source))
}

fn finish(monitor: &Monitor) {
    monitor.done.store(true, Ordering::SeqCst);
    for task in monitor.tasks.lock().unwrap().drain(..) {
        task.abort();
    }
    if let Some(pgid) = monitor.pgid.lock().unwrap().take() {
        super::shell::stop_group(pgid);
    }
    MONITORS.lock().unwrap().retain(|m| m.id != monitor.id);
    registry::bump();
}

enum Item {
    Line(String),
    End(String),
}

fn compile(input: &Value, key: &str) -> Result<Option<regex::Regex>, String> {
    match input.get(key).and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(raw) => regex::Regex::new(raw).map(Some).map_err(|err| format!("{key} is not a valid regex: {err}")),
    }
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(run_unboxed(ctx, input))
}

async fn run_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let filter = match compile(input, "filter") {
        Ok(r) => r,
        Err(e) => return ToolOutcome::err(e),
    };
    let until = match compile(input, "until") {
        Ok(r) => r,
        Err(e) => return ToolOutcome::err(e),
    };
    let timeout = Duration::from_millis(input.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(300_000).clamp(1_000, super::LONGEST_WAIT * 1_000));
    let max_events = input.get("max_events").and_then(|v| v.as_u64()).unwrap_or(50).max(1) as usize;
    let coalesce = input.get("coalesce_ms").and_then(|v| v.as_u64()).map(|ms| Duration::from_millis(ms.min(60_000)));
    let cut_in = input.get("cut_in").and_then(|v| v.as_bool()).unwrap_or(false);
    let field = |k: &str| input.get(k).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let sources: Vec<(&str, String)> = ["command", "file", "watch", "socket", "task_id"].iter().filter_map(|k| field(k).map(|v| (*k, v))).collect();
    let (kind, value) = match sources.as_slice() {
        [one] => one.clone(),
        [] => return ToolOutcome::err("Monitor needs one source: command, file, watch, socket or task_id."),
        _ => return ToolOutcome::err("Monitor takes one source at a time (command, file, watch, socket or task_id); start one monitor per source."),
    };
    let monitor = Arc::new(Monitor {
        id: registry::next_id("mon"),
        owner: ctx.session_id.clone(),
        source: format!("{kind} {value}"),
        has_until: until.is_some(),
        done: AtomicBool::new(false),
        tasks: Mutex::new(Vec::new()),
        pgid: Mutex::new(None),
    });
    let (tx, mut rx) = unbounded_channel::<Item>();
    let producer = match kind {
        "command" => {
            let mut prepared = super::sandbox::prepare(ctx, &value, input);
            let before = prepared.before.take();
            let (mut cmd, _) = prepared.command();
            cmd.current_dir(&ctx.cwd)
                .env("MECCHA", "1")
                .envs(super::stops::env(ctx, &value))
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true);
            let mut child = match cmd.spawn_group() {
                Ok(c) => c,
                Err(err) => return ToolOutcome::err(format!("Could not start the command: {err}")),
            };
            *monitor.pgid.lock().unwrap() = super::shell::register_group(child.id());
            let out = child.stdout.take();
            let err = child.stderr.take();
            let tx2 = tx.clone();
            tokio::spawn(async move {
                let a = async {
                    if let Some(out) = out {
                        pump(out, &tx2).await;
                    }
                };
                let b = async {
                    if let Some(err) = err {
                        pump(err, &tx2).await;
                    }
                };
                tokio::join!(a, b);
                let status = child.wait().await;
                let text = match status {
                    Ok(st) => match st.code() {
                        Some(code) => format!("the command exited with code {code}"),
                        None => "the command was killed by a signal".to_string(),
                    },
                    Err(e) => format!("the command failed: {e}"),
                };
                let text = match before.and_then(|before| before.after()) {
                    Some(note) => format!("{text}\n{note}"),
                    None => text,
                };
                let _ = tx2.send(Item::End(text));
            })
        }
        "file" => {
            let path = super::resolve(ctx, &value);
            // From the end as it is now, not when the task first runs.
            let from = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let tx2 = tx.clone();
            tokio::spawn(async move { tail_file(path, Some(from), &tx2, None).await })
        }
        "task_id" => {
            let Some(task) = ctx.state.background.lock().unwrap().get(&value).cloned() else {
                return ToolOutcome::err(format!("No background task '{value}'. Start one with Bash(run_in_background=true)."));
            };
            let tx2 = tx.clone();
            let status = task.status.clone();
            let path = task.output_path.clone();
            let from = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            tokio::spawn(async move { tail_file(path, Some(from), &tx2, Some(status)).await })
        }
        "watch" => {
            let tx2 = tx.clone();
            let cwd = ctx.cwd.clone();
            tokio::spawn(async move { watch_paths(cwd, value, &tx2).await })
        }
        "socket" => {
            if let Some(refused) = refused_socket(&value) {
                return ToolOutcome::err(refused);
            }
            let tx2 = tx.clone();
            let target = value.clone();
            tokio::spawn(async move { read_socket(target, &tx2).await })
        }
        _ => unreachable!(),
    };
    drop(tx);
    MONITORS.lock().unwrap().push(monitor.clone());
    let owner = monitor.owner.clone();
    let session_dir = ctx.session_dir.clone();
    let id = monitor.id.clone();
    let source = monitor.source.clone();
    let watcher = monitor.clone();
    let consumer = tokio::spawn(async move {
        let deadline = Instant::now() + timeout;
        let mut delivered = 0usize;
        let mut batch: Vec<String> = Vec::new();
        // When the first and the last line of the batch came.
        let mut batch_started: Option<(Instant, Instant)> = None;
        let post = |lines: &mut Vec<String>, end: Option<&str>| {
            if lines.is_empty() && end.is_none() {
                return;
            }
            let said = registry::Lines { id: id.clone(), source: source.clone(), lines: std::mem::take(lines), ended: end.map(str::to_string), session_dir: session_dir.clone() };
            registry::post_lines(&owner, said, cut_in);
        };
        let end_reason = loop {
            let now = Instant::now();
            if now >= deadline {
                break format!("timeout after {}s", timeout.as_secs());
            }
            let flush_at = batch_started.map(|(first, last)| coalesce.map_or((last + PAUSE).min(first + BURST), |hold| first + hold));
            let wake = flush_at.map(|f| f.min(deadline)).unwrap_or(deadline);
            let item = tokio::select! {
                item = rx.recv() => item,
                _ = tokio::time::sleep_until(tokio::time::Instant::from_std(wake)) => {
                    if flush_at.is_some_and(|f| Instant::now() >= f) {
                        post(&mut batch, None);
                        batch_started = None;
                    }
                    continue;
                }
            };
            match item {
                Some(Item::Line(line)) => {
                    let hit = until.as_ref().is_some_and(|re| re.is_match(&line));
                    if !hit && filter.as_ref().is_some_and(|re| !re.is_match(&line)) {
                        continue;
                    }
                    batch.push(line);
                    delivered += 1;
                    if hit {
                        break "until matched".to_string();
                    }
                    if delivered >= max_events {
                        break format!("max_events ({max_events}) reached");
                    }
                    if coalesce.is_some_and(|hold| hold.is_zero()) {
                        post(&mut batch, None);
                    } else {
                        batch_started = Some((batch_started.map_or_else(Instant::now, |(first, _)| first), Instant::now()));
                    }
                }
                Some(Item::End(reason)) => break reason,
                None => break "the source closed".to_string(),
            }
        };
        post(&mut batch, Some(&end_reason));
        finish(&watcher);
    });
    monitor.tasks.lock().unwrap().extend([producer.abort_handle(), consumer.abort_handle()]);
    if monitor.done.load(Ordering::SeqCst) {
        finish(&monitor); // it ended before its tasks were recorded
    }
    let until_note = if monitor.has_until {
        " Your turn stays open until `until` matches (or the timeout); keep working meanwhile or finish and the event will wake you."
    } else {
        ""
    };
    ToolOutcome::ok(format!(
        "Monitor {} watching {}. Matching lines arrive as <monitor-event id=\"{}\"> messages before your next step (deadline {}s).{until_note} TaskStop(task_id=\"{}\") cancels.",
        monitor.id,
        monitor.source,
        monitor.id,
        timeout.as_secs(),
        monitor.id
    ))
}

async fn pump<R: AsyncRead + Unpin>(reader: R, tx: &UnboundedSender<Item>) {
    let mut lines = BufReader::new(reader).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let line = super::terminal::clean_log(&line);
        if tx.send(Item::Line(line)).is_err() {
            break;
        }
    }
}

/// Follow a file from its end (or `from`), handling truncation; with a
/// task's status, end when the task is no longer running.
async fn tail_file(path: std::path::PathBuf, from: Option<u64>, tx: &UnboundedSender<Item>, status: Option<Arc<Mutex<String>>>) {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let size = |p: &std::path::Path| std::fs::metadata(p).map(|m| m.len()).ok();
    let mut offset = from.or_else(|| size(&path)).unwrap_or(0);
    let mut partial = String::new();
    loop {
        if let Some(len) = size(&path) {
            if len < offset {
                offset = 0; // truncated or rotated
            }
            if len > offset {
                if let Ok(mut f) = std::fs::File::open(&path) {
                    if f.seek(SeekFrom::Start(offset)).is_ok() {
                        let mut buf = Vec::new();
                        let _ = f.take((len - offset).min(4 * 1024 * 1024)).read_to_end(&mut buf);
                        offset += buf.len() as u64;
                        partial.push_str(&String::from_utf8_lossy(&buf));
                        while let Some(i) = partial.find('\n') {
                            let line: String = partial.drain(..=i).collect();
                            if tx.send(Item::Line(super::terminal::clean_log(line.trim_end_matches(['\n', '\r'])))).is_err() {
                                return;
                            }
                        }
                    }
                }
            }
        }
        if let Some(status) = &status {
            let now = status.lock().unwrap().clone();
            if now != "running" {
                if !partial.trim().is_empty() {
                    let _ = tx.send(Item::Line(std::mem::take(&mut partial)));
                }
                let _ = tx.send(Item::End(format!("the task {now}")));
                return;
            }
        }
        tokio::time::sleep(LOOK).await;
    }
}

/// Report files created, modified or removed under a path or glob.
async fn watch_paths(cwd: std::path::PathBuf, spec: String, tx: &UnboundedSender<Item>) {
    use std::collections::HashMap;
    let has_glob = spec.contains(['*', '?', '[', '{']);
    let (base, matcher) = if has_glob {
        let prefix: String = spec.split(['*', '?', '[', '{']).next().unwrap_or("").to_string();
        let base_rel = match prefix.rfind('/') {
            Some(i) => prefix[..i].to_string(),
            None => String::new(),
        };
        let base = crate::config::resolve_user_path(if base_rel.is_empty() { "." } else { &base_rel }, &cwd);
        let pattern = crate::config::resolve_user_path(&spec, &cwd).to_string_lossy().to_string();
        (base, globset::Glob::new(&pattern).ok().map(|g| g.compile_matcher()))
    } else {
        (crate::config::resolve_user_path(&spec, &cwd), None)
    };
    let matcher = Arc::new(matcher);
    fn scan(base: &std::path::Path, matcher: &Option<globset::GlobMatcher>) -> HashMap<std::path::PathBuf, (u64, std::time::SystemTime)> {
        let mut out = HashMap::new();
        let walker = ignore::WalkBuilder::new(base).hidden(false).git_ignore(true).build();
        for entry in walker.flatten().take(20_000) {
            let path = entry.path().to_path_buf();
            if !path.is_file() {
                continue;
            }
            if let Some(m) = matcher {
                if !m.is_match(&path) {
                    continue;
                }
            }
            if let Ok(meta) = entry.metadata() {
                out.insert(path, (meta.len(), meta.modified().unwrap_or(std::time::UNIX_EPOCH)));
            }
        }
        out
    }
    let snapshot = |base: std::path::PathBuf, matcher: Arc<Option<globset::GlobMatcher>>| async move { tokio::task::spawn_blocking(move || scan(&base, &matcher)).await.unwrap_or_default() };
    let mut looked = Instant::now();
    let mut known = snapshot(base.clone(), matcher.clone()).await;
    loop {
        // As often as it can be without keeping the machine busy with it.
        tokio::time::sleep((looked.elapsed() * 9).clamp(LOOK, Duration::from_millis(500))).await;
        looked = Instant::now();
        let now = snapshot(base.clone(), matcher.clone()).await;
        let show = |p: &std::path::Path| crate::theme::display_path(&p.to_string_lossy(), &cwd);
        let mut changes: Vec<String> = Vec::new();
        for (path, stamp) in &now {
            match known.get(path) {
                None => changes.push(format!("created {}", show(path))),
                Some(old) if old != stamp => changes.push(format!("modified {}", show(path))),
                _ => {}
            }
        }
        for path in known.keys() {
            if !now.contains_key(path) {
                changes.push(format!("removed {}", show(path)));
            }
        }
        changes.sort();
        for change in changes {
            if tx.send(Item::Line(change)).is_err() {
                return;
            }
        }
        known = now;
    }
}

/// Link-local and cloud-metadata addresses are never read.
fn refused_socket(target: &str) -> Option<String> {
    let host = target.strip_prefix("tcp://").map(|rest| rest.rsplit_once(':').map(|(h, _)| h).unwrap_or(rest));
    let host = host?.trim_matches(|c| c == '[' || c == ']');
    if host.starts_with("169.254.") || host.eq_ignore_ascii_case("metadata.google.internal") || host.starts_with("fd00:ec2") {
        return Some(format!("Refusing to read {target}: link-local / cloud metadata addresses are off limits."));
    }
    None
}

async fn read_socket(target: String, tx: &UnboundedSender<Item>) {
    if let Some(rest) = target.strip_prefix("tcp://") {
        match tokio::net::TcpStream::connect(rest).await {
            Ok(stream) => pump(stream, tx).await,
            Err(err) => {
                let _ = tx.send(Item::End(format!("could not connect to {target}: {err}")));
                return;
            }
        }
    } else if let Some(path) = target.strip_prefix("unix:").map(|p| p.trim_start_matches("//")) {
        #[cfg(unix)]
        match tokio::net::UnixStream::connect(path).await {
            Ok(stream) => pump(stream, tx).await,
            Err(err) => {
                let _ = tx.send(Item::End(format!("could not connect to {target}: {err}")));
                return;
            }
        }
        #[cfg(not(unix))]
        {
            let _ = path;
            let _ = tx.send(Item::End("unix sockets need a Unix system".to_string()));
            return;
        }
    } else {
        let _ = tx.send(Item::End(format!("socket must be tcp://host:port or unix:/path, not {target}")));
        return;
    }
    let _ = tx.send(Item::End("the socket closed".to_string()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_server::{MockServer, Reply};

    fn ctx(dir: &std::path::Path, session: &str) -> ToolContext {
        let mut ctx = crate::tools::tests::test_context(dir);
        ctx.session_id = session.to_string();
        ctx
    }

    async fn notices_until(session: &str, want: &str) -> String {
        let mut all = String::new();
        for _ in 0..200 {
            all.push_str(&registry::take_notices(session).join("\n"));
            if all.contains(want) {
                return all;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        all
    }

    #[tokio::test]
    async fn a_command_monitor_filters_and_stops_at_until() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path(), "mon-cmd");
        let out = run(&ctx, &json!({"command": "echo noise; echo 'step 1'; sleep 0.2; echo 'listening on 8080'; sleep 30", "filter": "step|listen", "until": "listening on", "coalesce_ms": 0})).await;
        assert!(!out.is_error, "{}", out.output);
        assert!(pending_until("mon-cmd"));
        let got = notices_until("mon-cmd", "until matched").await;
        assert!(got.contains("step 1") && got.contains("listening on 8080"), "{got}");
        assert!(!got.contains("\nnoise\n"), "filtered out: {got}");
        assert!(!pending_until("mon-cmd"), "until ends the watch (and kills the command)");
    }

    #[tokio::test]
    async fn a_file_monitor_tails_new_lines_and_task_stop_cancels() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path(), "mon-file");
        let log = dir.path().join("app.log");
        std::fs::write(&log, "old line\n").unwrap();
        let out = run(&ctx, &json!({"file": "app.log", "coalesce_ms": 100})).await;
        assert!(!out.is_error, "{}", out.output);
        let id = out.output.split_whitespace().nth(1).unwrap().to_string();
        use std::io::Write as _;
        std::fs::OpenOptions::new().append(true).open(&log).unwrap().write_all(b"new one\nnew two\n").unwrap();
        let got = notices_until("mon-file", "new two").await;
        assert!(got.contains("new one") && !got.contains("old line"), "{got}");
        assert!(got.contains("lines=\"2\""), "coalesced into one event: {got}");
        assert!(registry::stop_task(&id).is_some());
        assert!(registry::stop_task(&id).is_none());
    }

    #[tokio::test]
    async fn an_event_too_long_to_show_names_the_file_it_is_in() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path(), "mon-long");
        let out = run(&ctx, &json!({"command": "for i in $(seq 900); do echo \"line number $i\"; done", "coalesce_ms": 2000, "max_events": 900})).await;
        assert!(!out.is_error, "{}", out.output);
        let got = notices_until("mon-long", "ended=").await;
        let path = got.split("saved to ").nth(1).and_then(|rest| rest.split(": Read(").next()).unwrap_or_else(|| panic!("{got}"));
        assert!(std::fs::read_to_string(path).unwrap().contains("line number 450\n"), "{got}");
    }

    #[tokio::test]
    async fn a_watch_reports_created_and_modified_files() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path(), "mon-watch");
        std::fs::create_dir(dir.path().join("src")).unwrap();
        let out = run(&ctx, &json!({"watch": "src/**/*.rs", "coalesce_ms": 50, "max_events": 2})).await;
        assert!(!out.is_error, "{}", out.output);
        tokio::time::sleep(Duration::from_millis(700)).await;
        std::fs::write(dir.path().join("src/a.rs"), "fn main() {}").unwrap();
        std::fs::write(dir.path().join("src/notes.txt"), "ignored").unwrap();
        let got = notices_until("mon-watch", "created src/a.rs").await;
        assert!(got.contains("created src/a.rs") && !got.contains("notes.txt"), "{got}");
    }

    #[tokio::test]
    async fn sockets_stream_lines_and_metadata_addresses_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path(), "mon-sock");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let (mut s, _) = listener.accept().await.unwrap();
            s.write_all(b"event one\nevent two\n").await.unwrap();
        });
        let out = run(&ctx, &json!({"socket": format!("tcp://127.0.0.1:{port}"), "coalesce_ms": 0})).await;
        assert!(!out.is_error, "{}", out.output);
        let got = notices_until("mon-sock", "socket closed").await;
        assert!(got.contains("event one") && got.contains("event two"), "{got}");
        let refused = run(&ctx, &json!({"socket": "tcp://169.254.169.254:80"})).await;
        assert!(refused.is_error);
    }

    /// The model starts a monitor with `until` and answers at once; the
    /// turn waits for the event instead of ending, and the model sees it.
    #[tokio::test]
    async fn a_turn_waits_for_an_until_monitor_and_sees_its_event() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![
            Reply::Tool { name: "Monitor".into(), input: json!({"command": "sleep 0.5; echo 'server ready on 3000'", "until": "ready"}) },
            Reply::Text("waiting for the server".into()),
            Reply::Text("the server is ready".into()),
        ])
        .await;
        let runtime = crate::tools::tests::test_runtime(dir.path(), &server.url, 100_000, 10);
        let mut agent = crate::agent::test_agent(runtime, dir.path(), "mon-agent-turn");
        let result = agent.run_turn("start the dev server and tell me when it is up", &None).await;
        assert_eq!(result.result, "the server is ready", "{result:?}");
        let last = server.bodies.lock().unwrap().last().unwrap().to_string();
        assert!(last.contains("monitor-event") && last.contains("server ready on 3000"), "{last}");
    }
}
