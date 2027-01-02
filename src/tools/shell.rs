//! Bash tool with timeout, truncation, saved overflow, and background tasks.

use super::{human_bytes, line_preview, thousands, BackgroundTask, ToolContext, ToolOutcome};
use futures_util::future::BoxFuture;
use meccha_sys::proc::{self, signal_of, SpawnGroup as _};
use serde_json::Value;
use std::fs;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Lines of a running command shown live (and kept when it is interrupted).
const LIVE_TAIL_LINES: usize = 5;
/// Bytes of recent combined output kept to compute the live tail.
const LIVE_TAIL_BYTES: usize = 8 * 1024;

/// Output of the foreground command the main agent is running, for the tool
/// result when the user interrupts it.
static PARTIAL_OUTPUT: Mutex<Option<String>> = Mutex::new(None);

/// Process groups of commands Meccha started (each Bash command runs in its
/// own group, so its children and grandchildren can be stopped together).
/// Every group still alive is stopped when Meccha exits, however it exits.
static COMMAND_GROUPS: Mutex<Vec<i32>> = Mutex::new(Vec::new());

/// Background commands the person wants to go on after Meccha exits: process
/// group and command. They are not in `COMMAND_GROUPS`.
static KEPT: Mutex<Vec<(i32, String)>> = Mutex::new(Vec::new());

/// Whether this call starts something that is to outlive Meccha.
pub(crate) fn stays(input: &Value) -> bool {
    let set = |key: &str| input.get(key).and_then(Value::as_bool).unwrap_or(false);
    set("run_in_background") && set("keep")
}

/// The line that stops a command and all it started.
pub(super) fn how_to_stop(pgid: i32) -> String {
    if cfg!(windows) { format!("taskkill /T /F /PID {pgid}") } else { format!("kill -- -{pgid}") }
}

/// What was left running on purpose and how to stop it, for the last lines
/// before the exit; `None` when nothing was.
pub fn kept_note() -> Option<String> {
    let kept = KEPT.lock().unwrap_or_else(|p| p.into_inner());
    let lines: Vec<String> = kept
        .iter()
        .filter(|(pgid, _)| proc::group_alive(*pgid))
        .map(|(pgid, command)| {
            let command = command.split_whitespace().collect::<Vec<_>>().join(" ");
            let command = crate::security::secrets::redact(&command);
            let stop = how_to_stop(*pgid);
            format!("Still running: {} · process {pgid} · to stop it: {stop}", crate::theme::truncate_visible(&command, 80))
        })
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Whether the person wants this one to go on whatever ends.
pub(super) fn kept(pgid: i32) -> bool {
    KEPT.lock().unwrap_or_else(|p| p.into_inner()).iter().any(|(kept, _)| *kept == pgid)
}

pub(crate) fn register_group(pid: Option<u32>) -> Option<i32> {
    let pgid = pid? as i32;
    let mut groups = COMMAND_GROUPS.lock().unwrap_or_else(|p| p.into_inner());
    groups.push(pgid);
    // Stopped too when Meccha is killed outright and cannot do it itself.
    super::running::watch(true, pgid, &groups);
    Some(pgid)
}

/// A group nothing is left of: its number may be another program's soon.
pub(super) fn forget_group(pgid: i32) {
    if !proc::group_alive(pgid) {
        COMMAND_GROUPS.lock().unwrap_or_else(|p| p.into_inner()).retain(|g| *g != pgid);
        super::running::watch(false, pgid, &[]);
    }
}

/// Stop a command and everything it started, including processes that
/// moved to their own group: asked now, ended shortly after when anything
/// ignores that.
pub fn stop_group(pgid: i32) {
    let trees = proc::trees(&[pgid]);
    trees.iter().for_each(proc::Tree::ask);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        trees.iter().for_each(proc::Tree::kill);
        COMMAND_GROUPS.lock().unwrap_or_else(|p| p.into_inner()).retain(|g| *g != pgid);
        super::running::watch(false, pgid, &[]);
    });
}

static LEAVING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether Meccha is on its way out and has stopped its commands.
pub(super) fn leaving() -> bool {
    LEAVING.load(std::sync::atomic::Ordering::SeqCst)
}

/// Meccha ends: stop every command it started that is still running (also
/// what they left running in the background). No command runs or returns in
/// this process after it, so it is for the way out only; one session stops
/// its own with [`super::behind::stop_own`]. Safe from the exit-signal thread.
pub fn leave_for_good() {
    LEAVING.store(true, std::sync::atomic::Ordering::SeqCst);
    let groups = std::mem::take(&mut *COMMAND_GROUPS.lock().unwrap_or_else(|p| p.into_inner()));
    if groups.is_empty() {
        return;
    }
    let trees = proc::trees(&groups);
    trees.iter().for_each(proc::Tree::ask);
    std::thread::sleep(Duration::from_millis(300));
    trees.iter().for_each(proc::Tree::kill);
}

/// Stops a foreground command's whole group if the call is abandoned
/// (interrupted turn, timeout). A command that finished keeps its group
/// registered, so anything it left running is stopped when Meccha exits.
pub(crate) struct GroupGuard {
    pgid: Option<i32>,
    pub(crate) finished: bool,
}

impl GroupGuard {
    pub(crate) fn new(pid: Option<u32>) -> Self {
        Self { pgid: register_group(pid), finished: false }
    }
}

impl Drop for GroupGuard {
    fn drop(&mut self) {
        if let (Some(pgid), false) = (self.pgid, self.finished) {
            stop_group(pgid);
        }
    }
}

/// Take what the interrupted foreground command had printed (its last lines).
pub fn take_partial_output() -> Option<String> {
    PARTIAL_OUTPUT.lock().unwrap().take()
}

/// The longest a new background command is watched before its result is
/// returned, so a command that dies at startup is reported as failed.
const BACKGROUND_SETTLE: Duration = Duration::from_millis(1500);
/// Once it has printed something and then nothing for this long, it is
/// under way: its result is returned without waiting for the rest.
const BACKGROUND_QUIET: Duration = Duration::from_millis(200);
/// How often a new background command is looked at.
const BACKGROUND_POLL: Duration = Duration::from_millis(20);
/// Output of a new background command shown in its start result.
const BACKGROUND_EARLY_BYTES: usize = 4_000;

/// The last `max` bytes of a file (empty when it can't be read).
pub(super) fn file_tail(path: &std::path::Path, max: usize) -> Vec<u8> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = fs::File::open(path) else {
        return Vec::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(max as u64);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::with_capacity((len - start) as usize);
    let _ = file.take(max as u64).read_to_end(&mut buf);
    buf
}

/// The last `max` non-empty lines of raw terminal output, as a terminal
/// would show them (a progress bar in its last state).
pub(crate) fn output_tail(bytes: &[u8], max: usize) -> Vec<String> {
    let text = meccha_stage::clean::clean(&meccha_sys::term::decode(bytes));
    let mut lines: Vec<String> = text.split('\n').map(|line| line.trim_end().to_string()).filter(|line| !line.is_empty()).collect();
    let skip = lines.len().saturating_sub(max);
    lines.drain(..skip);
    lines
}

fn benign_exit_one(command: &str) -> bool {
    let cleaned = command.replace("2>/dev/null", "");
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    let first = words.first().copied().unwrap_or("");
    if matches!(first, "grep" | "egrep" | "fgrep" | "rg" | "find" | "diff" | "test" | "[") {
        return true;
    }
    if first == "git" && matches!(words.get(1).copied(), Some("diff") | Some("grep")) {
        return true;
    }
    false
}

fn save_full_output(ctx: &ToolContext, output: &str) -> Option<std::path::PathBuf> {
    let dir = ctx.session_dir.join("tool-output");
    fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("bash-{}.txt", uuid::Uuid::new_v4().simple()));
    fs::write(&path, output).ok()?;
    Some(path)
}

/// Most characters of command output returned inline: what the agent keeps
/// inline for this context window, at most 30,000.
fn inline_budget(ctx: &ToolContext) -> usize {
    ctx.runtime.inline_output_limit().min(30_000).saturating_sub(600).max(2_000)
}

/// `SIGTERM (15)`.
fn signal_name(signal: i32) -> String {
    let name = match signal {
        1 => "SIGHUP",
        2 => "SIGINT",
        6 => "SIGABRT",
        9 => "SIGKILL",
        11 => "SIGSEGV (crash)",
        13 => "SIGPIPE",
        15 => "SIGTERM",
        _ => "signal",
    };
    format!("{name} ({signal})")
}

/// Why a command ended without an exit code: the signal that killed it, in
/// words, so the model never has to guess at a bare failure.
fn termination_note(status: &std::process::ExitStatus, command: &str) -> Option<String> {
    {
        if let Some(why) = proc::crash_of(status) {
            return Some(format!("The program crashed: {why}."));
        }
        let signal = signal_of(status)?;
        let mut note = format!("The command was killed by {} before it finished.", signal_name(signal));
        let self_kill = ["pkill", "killall", "pgrep", "kill "].iter().any(|k| command.contains(k)) && command.contains("-f");
        if self_kill || (signal == 15 || signal == 9) && command.contains("kill") {
            note.push_str(
                " A process-matching kill (`pkill -f PATTERN`, `kill $(pgrep -f PATTERN)`) also matches the shell running this command, because PATTERN appears in its own command line, so it can kill itself. Match by exact PID, or make the pattern not match itself (e.g. `pkill -f '[f]irefox'`).",
            );
        } else if signal == 9 {
            note.push_str(" SIGKILL often means the system ran out of memory (OOM killer).");
        }
        Some(note)
    }
}

/// A stream too large to read back whole, kept on disk for paging.
pub(crate) struct KeptStream {
    pub name: &'static str,
    pub path: std::path::PathBuf,
    pub bytes: u64,
}

pub(super) fn format_process_output(
    ctx: &ToolContext,
    command: &str,
    stdout: &str,
    stderr: &str,
    exit_code: Option<i32>,
    kept: &[KeptStream],
) -> ToolOutcome {
    let mut parts = Vec::new();
    let stdout = stdout.trim_end();
    let stderr = stderr.trim_end();
    if !stdout.is_empty() {
        parts.push(format!("stdout:\n{stdout}"));
    }
    if !stderr.is_empty() {
        parts.push(format!("stderr:\n{stderr}"));
    }
    if parts.is_empty() {
        parts.push("(no output)".to_string());
    }
    let joined = parts.join("\n\n");
    let exit_line = exit_code.map(|code| format!("Exit code: {code}"));
    let is_error = match exit_code {
        Some(0) => false,
        Some(1) if benign_exit_one(command) => false,
        Some(_) | None => true,
    };
    let budget = inline_budget(ctx);
    let mut output = if joined.chars().count() > budget || !kept.is_empty() {
        let preview = line_preview(&joined, budget);
        let mut text = preview.text.clone();
        if !kept.is_empty() {
            // Too big to hold: the raw streams stay on disk.
            for stream in kept {
                text.push_str(&format!(
                    "\n\n[Meccha: {} was {}, too large to read back whole; the middle is not shown. The full {} is saved to {}: Grep it, Read it with offset/limit, or `tail -n 200` it]",
                    stream.name,
                    human_bytes(stream.bytes),
                    stream.name,
                    meccha_sys::path::shown(&stream.path)
                ));
            }
        } else if let Some(path) = save_full_output(ctx, &joined) {
            text.push_str(&format!(
                "\n\n[Meccha: output cut: showing lines 1–{} and {}–{} of {} ({} chars). The full output is saved to {}: Read(file_path=\"{}\", offset={}) shows the omitted lines, or Grep it]",
                thousands(preview.head_lines),
                thousands(preview.tail_from + 1),
                thousands(preview.total_lines),
                thousands(preview.total_lines),
                thousands(joined.chars().count()),
                meccha_sys::path::shown(&path),
                meccha_sys::path::shown(&path),
                preview.head_lines + 1
            ));
        } else {
            text.push_str(&format!(
                "\n\n[Meccha: output cut: showing lines 1–{} and {}–{} of {}; re-run the command with its output narrowed (| grep PATTERN, | head -n N, | tail -n N) to see the rest]",
                thousands(preview.head_lines),
                thousands(preview.tail_from + 1),
                thousands(preview.total_lines),
                thousands(preview.total_lines)
            ));
        }
        text
    } else {
        joined
    };
    // Pages fetched with curl, wget and the like join WebFetch's record.
    let cache_root = crate::research::cache::cache_root(&ctx.cwd, &ctx.session_dir);
    if let Some(note) = crate::research::citations::record_shell_command(&ctx.session_id, command, stdout, stderr, exit_code, &cache_root) {
        output.push_str(&format!("\n\n{note}"));
    }
    if let Some(line) = exit_line {
        output.push_str(&format!("\n\n{line}"));
    }
    ToolOutcome {
        output,
        is_error,
        image: None,
    }
}

/// Where a command runs: the session's working directory or, when that was
/// removed or renamed (a cleanup, a pruned worktree, a command), a stand-in
/// directory of the session's, with a note saying so. Spawning in a missing
/// directory fails with "No such file or directory", which read as if bash
/// were missing, and then no command could run at all, not even the
/// `mkdir -p` that recovers. The stand-in is not an ancestor of the missing
/// directory: relative paths there would reach files the command never
/// meant (`rm -rf build` one level up).
fn run_dir(ctx: &ToolContext) -> Result<(std::path::PathBuf, Option<String>), ToolOutcome> {
    if ctx.cwd.is_dir() {
        return Ok((ctx.cwd.clone(), None));
    }
    let stand_in = ctx.session_dir.join("missing-cwd");
    if fs::create_dir_all(&stand_in).is_err() || !stand_in.is_dir() {
        return Err(ToolOutcome::err(format!(
            "The working directory {} no longer exists (removed or renamed), so no command can start. Recreate it, for example by writing a file inside it with Write.",
            meccha_sys::path::shown(&ctx.cwd)
        )));
    }
    let note = format!(
        "[The working directory {} no longer exists; this command ran in a stand-in directory ({}), so relative paths did not reach your files. Recreate it (mkdir -p {}) or use absolute paths.]",
        meccha_sys::path::shown(&ctx.cwd),
        meccha_sys::path::shown(&stand_in),
        meccha_sys::path::shown(&ctx.cwd)
    );
    Ok((stand_in, Some(note)))
}

pub fn run_bash<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(run_bash_unboxed(ctx, input))
}

async fn run_bash_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let (dir, dir_note) = match run_dir(ctx) {
        Ok(found) => found,
        Err(outcome) => return outcome,
    };
    let mut outcome = run_bash_in(ctx, input, &dir).await;
    if let Some(note) = dir_note {
        outcome.output = format!("{note}\n{}", outcome.output);
    }
    outcome
}

/// A timeout as milliseconds. No command is given less than a second, so a
/// smaller number was meant as seconds, the unit of the other tools.
pub(super) fn timeout_in_ms(asked: u64) -> u64 {
    if asked < 1_000 {
        asked * 1_000
    } else {
        asked
    }
}

/// The id of a new background task and the file its output goes to.
pub(super) fn new_task(ctx: &ToolContext) -> std::io::Result<(String, std::path::PathBuf)> {
    let id = format!("bg_{}", ctx.state.next_background_id.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
    let dir = ctx.session_dir.join("background");
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{id}.log"));
    Ok((id, path))
}

/// Copies what a command printed since the last call into its task's log.
struct Follow {
    from: std::path::PathBuf,
    at: u64,
}

impl Follow {
    fn copy(&mut self, log: &std::path::Path) {
        use std::io::{Read, Seek, SeekFrom};
        let Ok(mut file) = fs::File::open(&self.from) else { return };
        if file.metadata().map(|m| m.len()).unwrap_or(0) <= self.at || file.seek(SeekFrom::Start(self.at)).is_err() {
            return;
        }
        let Ok(mut log) = fs::OpenOptions::new().create(true).append(true).open(log) else { return };
        self.at += std::io::copy(&mut file.take(8 * 1024 * 1024), &mut log).unwrap_or(0);
    }
}

/// Put a running command among the background tasks and keep its status
/// (and, with `follow`, its log) current until it ends.
#[allow(clippy::too_many_arguments)]
fn watch_task(
    ctx: &ToolContext,
    id: String,
    command: &str,
    description: String,
    child: tokio::process::Child,
    running: Option<super::running::Running>,
    output_path: std::path::PathBuf,
    started_at: String,
    mut follow: Vec<Follow>,
    before: Option<crate::tools::sandbox::held::Before>,
) -> BackgroundTask {
    let task = BackgroundTask {
        id: id.clone(),
        command: command.to_string(),
        description,
        output_path: output_path.clone(),
        child: Arc::new(Mutex::new(Some(child))),
        status: Arc::new(Mutex::new("running".to_string())),
        started_at,
        read_offset: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        going: Default::default(),
    };
    let _ = task.going.by.set(ctx.session_id.clone());
    let (slot, shown) = (task.child.clone(), task.status.clone());
    tokio::spawn(async move {
        // What it did to files that are held goes to the end of its log.
        let over = |log: &std::path::Path| {
            if let Some(note) = before.and_then(|before| before.after()) {
                let _ = fs::OpenOptions::new().append(true).open(log).and_then(|mut log| std::io::Write::write_all(&mut log, format!("\n{note}\n").as_bytes()));
            }
        };
        let born = Instant::now();
        loop {
            // Closely while its start is watched, then now and then.
            let pause = if born.elapsed() < BACKGROUND_SETTLE { BACKGROUND_POLL } else { Duration::from_millis(50) };
            tokio::time::sleep(pause).await;
            let ended = match slot.lock().unwrap().as_mut().map(|child| child.try_wait()) {
                Some(Ok(None)) => None,
                Some(Ok(Some(st))) => Some(match (st.code(), signal_of(&st)) {
                    (Some(code), _) => format!("exited {code}"),
                    (None, Some(sig)) => format!("killed by {}", signal_name(sig)),
                    (None, None) => "ended".to_string(),
                }),
                Some(Err(err)) => Some(format!("error: {err}")),
                None => {
                    over(&output_path);
                    running.map(super::running::Running::over);
                    return;
                }
            };
            for stream in follow.iter_mut() {
                stream.copy(&output_path);
            }
            if let Some(ended) = ended {
                for stream in follow {
                    let _ = fs::remove_file(stream.from);
                }
                over(&output_path);
                let mut status = shown.lock().unwrap();
                // A stop that was asked for stays "stopped", not a failure.
                if status.as_str() != "stopped" {
                    *status = ended;
                }
                drop(status);
                running.map(super::running::Running::over);
                super::registry::bump();
                return;
            }
        }
    });
    ctx.state.background.lock().unwrap().insert(id, task.clone());
    task
}

/// How the result opens of a command that went on in the background because
/// the person wrote something. What was to follow it did not run.
pub const MOVED: &str = "Still running, now in the background: the person wrote to you while it ran";

/// A command about to end is not moved to the background for a message.
pub(super) const STEER_GRACE: Duration = Duration::from_millis(150);

/// Has a shell held ready once a command is over.
struct HoldNext<'a>(&'a ToolContext, &'a std::path::Path);

impl Drop for HoldNext<'_> {
    fn drop(&mut self) {
        // Not while the program ends.
        if tokio::runtime::Handle::try_current().is_ok() && !leaving() {
            super::ready::hold(self.0, self.1);
        }
    }
}

async fn run_bash_in(ctx: &ToolContext, input: &Value, dir: &std::path::Path) -> ToolOutcome {
    let Some(command) = input.get("command").and_then(|v| v.as_str()) else {
        return ToolOutcome::err("Bash requires 'command' as a string.");
    };
    if command.trim().is_empty() {
        return ToolOutcome::err("Bash command must not be empty.");
    }
    let given = input.get("timeout").and_then(|v| v.as_u64()).map(|ms| timeout_in_ms(ms).clamp(1_000, MAX_TIMEOUT_MS));
    let timeout_ms = given.unwrap_or(120_000);
    let run_in_background = input
        .get("run_in_background")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let description = input
        .get("description")
        .and_then(|v| v.as_str())
        .map(|d| d.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    if run_in_background {
        let (id, output_path) = match new_task(ctx) {
            Ok(new) => new,
            Err(err) => return ToolOutcome::err(format!("Cannot create background output directory: {err}")),
        };
        // In the daemon a background command is a managed job: detached from
        // Meccha's lifetime, with PID, start time and exit code recorded.
        let managed = ctx.state.daemon.in_daemon();
        let log_file = match fs::File::create(&output_path) {
            Ok(f) => f,
            Err(err) => return ToolOutcome::err(format!("Cannot create background log: {err}")),
        };
        let stderr_file = match log_file.try_clone() {
            Ok(f) => f,
            Err(err) => return ToolOutcome::err(format!("Cannot clone background log handle: {err}")),
        };
        let mut prepared = crate::tools::sandbox::prepare(ctx, command, input);
        let child = if managed {
            drop((log_file, stderr_file));
            let run = prepared.shell_line();
            crate::daemon::jobs::spawn_managed(&ctx.session_dir, dir, (&ctx.session_id, ctx.permissions.current_mode()), &id, command, run.as_deref(), &description, &output_path)
                .map(|(child, _)| child)
        } else {
            let mut run = prepared.command().0;
            run.current_dir(dir)
                .env("MECCHA", "1")
                .env("MECCHA_SESSION_ID", &ctx.session_id)
                .envs([crate::security::daemon_guard::rights(&ctx.session_id, ctx.permissions.current_mode())])
                .envs(crate::security::shell_env(command, &ctx.cwd))
                .envs(super::stops::env(ctx, command))
                .stdin(Stdio::null())
                .stdout(Stdio::from(log_file))
                .stderr(Stdio::from(stderr_file));
            // Windows ends a group with the program that started it.
            if cfg!(windows) && stays(input) { run.spawn_detached() } else { run.spawn_group() }
        };
        let number = child.as_ref().ok().and_then(|c| c.id()).map(|pid| format!("\nProcess: {pid}")).unwrap_or_default();
        let child = match child {
            Ok(c) => c,
            Err(err) => return ToolOutcome::err(format!("Failed to start background command: {err}. {}", meccha_sys::shell::MISSING)),
        };
        let kept = child.id().filter(|_| stays(input) && !managed).map(|pid| pid as i32);
        let running = if managed {
            None
        } else {
            match kept {
                Some(pgid) => KEPT.lock().unwrap_or_else(|p| p.into_inner()).push((pgid, command.to_string())),
                None => drop(register_group(child.id())),
            }
            super::running::note(&ctx.session_dir, command, child.id(), Some(&id), &[&output_path])
        };
        let started_at = chrono::Utc::now().to_rfc3339();
        let task = watch_task(ctx, id.clone(), command, description, child, running, output_path.clone(), started_at, Vec::new(), prepared.before.take());
        let (read_offset, status) = (task.read_offset, task.status);
        // A command that fails at startup (port in use, missing module, typo)
        // exits within moments: wait briefly so the result says so, rather
        // than reporting it as running while the model goes on to use it.
        // One that has said what it has to say is not waited for any longer.
        let settle = Instant::now();
        let mut printed = (0u64, settle);
        while settle.elapsed() < BACKGROUND_SETTLE && status.lock().unwrap().as_str() == "running" {
            let size = fs::metadata(&output_path).map(|m| m.len()).unwrap_or(0);
            if size != printed.0 {
                printed = (size, Instant::now());
            } else if size > 0 && printed.1.elapsed() >= BACKGROUND_QUIET {
                break;
            }
            tokio::time::sleep(BACKGROUND_POLL).await;
        }
        let state = status.lock().unwrap().clone();
        let early = file_tail(&output_path, BACKGROUND_EARLY_BYTES);
        let seen = fs::metadata(&output_path).map(|m| m.len()).unwrap_or(0);
        read_offset.store(seen, std::sync::atomic::Ordering::SeqCst);
        let early = meccha_sys::term::decode(&early).trim_end().to_string();
        if state != "running" {
            let shown = if early.is_empty() { "(no output)".to_string() } else { early };
            let text = format!(
                "The background command already finished ({state}) within {:.1}s of starting.\nOutput:\n{shown}",
                settle.elapsed().as_secs_f32()
            );
            return if state == "exited 0" { ToolOutcome::ok(text) } else { ToolOutcome::err(text) };
        }
        let mut text = format!(
            "Command started in the background.\nTask ID: {id}{number}\nOutput: {}\nCheck it with BashOutput(task_id=\"{id}\", wait=60) (only new output each time), or stop it with TaskStop(task_id=\"{id}\").",
            meccha_sys::path::shown(&output_path)
        );
        if managed {
            text.push_str(&format!("\nThis is a managed job: it keeps running across daemon restarts. To sleep until it ends without spending tokens, call Wait with condition {{\"type\": \"job\", \"job\": \"{id}\"}}."));
        }
        if let Some(pgid) = kept {
            text.push_str(&format!("\nIt goes on after Meccha exits. Tell the person where to reach it, that it is process {pgid}, and that `kill -- -{pgid}` stops it."));
        }
        if !early.is_empty() {
            text.push_str(&format!("\nOutput so far:\n{early}"));
        }
        if let Some(rest) = BACKGROUND_SETTLE.checked_sub(settle.elapsed()) {
            tokio::spawn(report_early_failure(ctx.session_id.clone(), id, status, output_path, read_offset, seen, rest));
        }
        return ToolOutcome::ok(text);
    }

    // stdout/stderr go to files, not memory: a long command can print
    // gigabytes. Only a bounded head and tail are read back.
    let out_dir = ctx.session_dir.join("tool-output");
    if let Err(err) = fs::create_dir_all(&out_dir) {
        return ToolOutcome::err(format!("Cannot create output directory: {err}"));
    }
    let stem = uuid::Uuid::new_v4().simple().to_string();
    let stdout_path = out_dir.join(format!("bash-{stem}.stdout"));
    let stderr_path = out_dir.join(format!("bash-{stem}.stderr"));
    let (stdout_file, stderr_file) = match (fs::File::create(&stdout_path), fs::File::create(&stderr_path)) {
        (Ok(o), Ok(e)) => (o, e),
        (Err(err), _) | (_, Err(err)) => return ToolOutcome::err(format!("Cannot create output files: {err}")),
    };
    let prepared = crate::tools::sandbox::prepare(ctx, command, input);
    let (mut command_builder, sandboxed) = prepared.command();
    let denial_mark = crate::tools::sandbox::denial_mark();
    let mut env = vec![("MECCHA_SESSION_ID".to_string(), ctx.session_id.clone()), crate::security::daemon_guard::rights(&ctx.session_id, ctx.permissions.current_mode())];
    // Read-only runs neutralize repository config that runs programs;
    // the canary rides along (security::shell_env).
    env.extend(crate::security::shell_env(command, &ctx.cwd));
    env.extend(super::stops::env(ctx, command));
    // The next command finds its shell ready, however this one ends.
    let _next = prepared.plain().is_some().then(|| HoldNext(ctx, dir));
    let ready = prepared.plain().and_then(|line| super::ready::take(ctx, dir, line, &env, &stdout_path, &stderr_path));
    command_builder
        .current_dir(dir)
        .env("MECCHA", "1")
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file))
        .kill_on_drop(true);
    let mut child = match ready.map_or_else(|| command_builder.spawn_group(), Ok) {
        Ok(c) => c,
        Err(err) => {
            let _ = fs::remove_file(&stdout_path);
            let _ = fs::remove_file(&stderr_path);
            return ToolOutcome::err(format!("Failed to start {}: {err}. {}", meccha_sys::shell::name(), meccha_sys::shell::MISSING));
        }
    };
    let mut group = GroupGuard::new(child.id());
    let running = super::running::note(&ctx.session_dir, command, child.id(), None, &[&stdout_path, &stderr_path]);
    let started_at = chrono::Utc::now().to_rfc3339();
    // While it runs, show the command's latest lines live (main agent only),
    // read from the ends of its output files; an interrupt keeps them.
    let live = ctx.event_tx.clone();
    if live.is_some() {
        *PARTIAL_OUTPUT.lock().unwrap() = None;
    }
    let (began, since) = (Instant::now(), std::time::SystemTime::now());
    let expected = ctx.state.runs.expected(command);
    // A timeout is a guess of how long it takes: where a command can go on in
    // the background it says how long to wait, and no work is lost by it.
    let patience = if ctx.long_goes_on { super::behind::patience(ctx, expected.as_ref().map(|e| e.took)).min(given.map_or(Duration::MAX, |_| Duration::from_millis(timeout_ms))) } else { Duration::MAX };
    let limit = if ctx.long_goes_on { Duration::MAX } else { Duration::from_millis(timeout_ms) };
    let mut progress = crate::clock::Progress::default();
    let mut looked = began;
    // Who only lets time pass waits for somebody: a word or a report from
    // them ends it.
    let others = &ctx.state.background_agents;
    let (waits, works) = (crate::agent::only_waits(command), others.more_than(&ctx.session_id, 0));
    let mut heard = false;
    let waited = tokio::time::timeout(limit, async {
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        let mut shown: Vec<String> = Vec::new();
        let mut written: Option<tokio::time::Instant> = None;
        loop {
            tokio::select! {
                exit = child.wait() => break Some(exit),
                _ = async {
                    tokio::select! {
                        _ = super::tell::came(&ctx.session_id) => {}
                        _ = others.wait_any(&ctx.session_id), if works => {}
                    }
                }, if waits => {
                    heard = true;
                    break None;
                }
                // Something the person wrote goes to the model now, not when
                // a long command is over.
                _ = crate::agent::person_wrote(ctx), if written.is_none() => written = Some(tokio::time::Instant::now() + STEER_GRACE),
                _ = tokio::time::sleep_until(written.unwrap_or_else(tokio::time::Instant::now)), if written.is_some() => {
                    if crate::agent::person_waits(ctx) {
                        break None;
                    }
                    written = None;
                }
                _ = tick.tick() => {
                    if began.elapsed() >= patience {
                        break None;
                    }
                    if looked.elapsed() >= Duration::from_secs(2) {
                        looked = Instant::now();
                        let mut recent = file_tail(&stdout_path, 4_096);
                        recent.push(b'\n');
                        recent.extend(file_tail(&stderr_path, 4_096));
                        progress.look(&String::from_utf8_lossy(&recent));
                    }
                    if live.is_none() {
                        continue;
                    }
                    let mut recent = file_tail(&stdout_path, LIVE_TAIL_BYTES);
                    recent.extend(file_tail(&stderr_path, LIVE_TAIL_BYTES / 2));
                    let tail = output_tail(&recent, LIVE_TAIL_LINES);
                    if tail != shown {
                        *PARTIAL_OUTPUT.lock().unwrap() = Some(tail.join("\n"));
                        if let Some(tx) = &live {
                            let _ = tx.send(crate::agent::AgentEvent::ToolProgress { call: ctx.call.clone(), tail: tail.clone() });
                        }
                        shown = tail;
                    }
                }
            }
        }
    })
    .await;
    if live.is_some() {
        *PARTIAL_OUTPUT.lock().unwrap() = None;
    }
    if matches!(waited, Ok(None)) && !heard {
        if let Ok((id, log)) = new_task(ctx) {
            group.finished = true;
            let so_far = {
                let mut bytes = file_tail(&stdout_path, BACKGROUND_EARLY_BYTES);
                bytes.extend(file_tail(&stderr_path, BACKGROUND_EARLY_BYTES / 2));
                output_tail(&bytes, 40).join("\n")
            };
            let mut follow = vec![Follow { from: stdout_path, at: 0 }, Follow { from: stderr_path, at: 0 }];
            // Its place is told now, so it is there before the first word.
            let _ = fs::File::create(&log);
            follow.iter_mut().for_each(|stream| stream.copy(&log));
            let task = watch_task(ctx, id.clone(), command, description, child, running, log.clone(), started_at, follow, prepared.before);
            task.read_offset.store(fs::metadata(&log).map(|m| m.len()).unwrap_or(0), std::sync::atomic::Ordering::SeqCst);
            *task.going.progress.lock().unwrap() = progress;
            if ctx.long_goes_on {
                super::behind::look_after(ctx, &task, crate::permissions::is_read_only_bash(command), began);
            }
            if !crate::agent::person_waits(ctx) {
                let known = super::behind::outlook(ctx, &task.going, dir, since, expected.map(|e| e.text()).as_deref());
                return super::behind::moved(&task, began.elapsed(), &known, &so_far);
            }
            return ToolOutcome::ok(format!(
                "{MOVED}, and what they wrote follows. The command goes on unharmed; do not start it again.\nTask ID: {id}\nOutput: {}\nAfter you have dealt with the message: BashOutput(task_id=\"{id}\", wait=60) waits for it, TaskStop(task_id=\"{id}\") stops it.\nOutput so far:\n{}",
                log.display(),
                if so_far.is_empty() { "(nothing yet)" } else { &so_far }
            ));
        }
    }
    if !matches!(waited, Ok(Some(_))) {
        // Timed out: stop the command and everything it started.
        if let Some(pgid) = group.pgid {
            stop_group(pgid);
        }
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
    if leaving() {
        // Stopped by that, not over: the next run of the session says so.
        std::future::pending::<()>().await;
    }
    group.finished = true;
    let left = group.pgid.and_then(|pgid| {
        forget_group(pgid);
        super::stops::left_running(pgid)
    });
    running.map(super::running::Running::over);
    let (stdout, stdout_cut) = read_bounded(&stdout_path);
    let (stderr, stderr_cut) = read_bounded(&stderr_path);
    // Streams too large to read back whole stay on disk to be paged; the
    // rest are removed.
    let mut kept = Vec::new();
    for (name, path, cut) in [("stdout", &stdout_path, stdout_cut), ("stderr", &stderr_path, stderr_cut)] {
        if cut {
            let bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            kept.push(KeptStream { name, path: path.clone(), bytes });
        } else {
            let _ = fs::remove_file(path);
        }
    }
    let mut out = match waited {
        Ok(Some(Ok(status))) => {
            let mut out = format_process_output(ctx, command, &stdout, &stderr, status.code(), &kept);
            if let Some(note) = termination_note(&status, command) {
                out.output = format!("{}\n\n{note}", out.output);
                out.is_error = true;
            }
            out
        }
        Ok(Some(Err(err))) => ToolOutcome::err(format!("Command failed to run: {err}")),
        Ok(None) if heard => ToolOutcome::ok(format!("Waited {} s. The rest was left out: an agent you work with wrote to you or is done, and that follows.", began.elapsed().as_secs())),
        // Nowhere to put a background task's log.
        Ok(None) => ToolOutcome::err("The person wrote to you while the command ran, and it could not go on in the background, so it was stopped."),
        Err(_) => {
            let mut out = format_process_output(ctx, command, &stdout, &stderr, None, &kept);
            out.output = format!(
                "Command timed out after {} seconds and was terminated.\n\n{}",
                timeout_ms / 1000,
                out.output
            );
            out.is_error = true;
            out
        }
    };
    if let Some(note) = crate::scope::refused(ctx, command).await {
        out.output.push_str(&format!("\n\n{note}"));
    }
    if let Some(label) = sandboxed {
        if out.is_error {
            if let Some(hint) = crate::tools::sandbox::denial_hint(&label, &format!("{stdout}\n{stderr}"), denial_mark) {
                out.output.push_str(&format!("\n\n{hint}"));
            }
        }
        if let Some(note) = prepared.before.and_then(|before| before.after()) {
            out.output.push_str(&format!("\n\n{note}"));
        }
        out.output.push_str(&format!("\n[sandbox: {label}]"));
    }
    if let Some(left) = left {
        out.output.push_str(&format!("\n\n{left}"));
    }
    // What it drew is looked at next: that comes with it.
    if !out.is_error && ctx.long_goes_on && [command, stdout.as_str(), stderr.as_str()].into_iter().any(crate::look::names_a_picture) {
        let (own, command, said, dir) = (ctx.clone(), command.to_string(), format!("{stdout}\n{stderr}"), dir.to_path_buf());
        if let Ok(Some(seen)) = tokio::task::spawn_blocking(move || crate::look::made(&own, &command, &said, &dir, since)).await {
            out.output.push_str(&format!("\n\n{}", seen.output));
            out.image = seen.image;
        }
    }
    out
}

/// A background command whose start was reported before the whole settle
/// time (`rest` of it is left) may still fail within it: the agent is told
/// before its next step, unless it has looked at the command since.
async fn report_early_failure(
    session: String,
    id: String,
    status: Arc<Mutex<String>>,
    output: std::path::PathBuf,
    read_offset: Arc<std::sync::atomic::AtomicU64>,
    seen: u64,
    rest: Duration,
) {
    let until = Instant::now() + rest;
    let state = loop {
        let state = status.lock().unwrap().clone();
        if state != "running" {
            break state;
        }
        if Instant::now() >= until {
            return;
        }
        tokio::time::sleep(BACKGROUND_POLL).await;
    };
    let offset = std::sync::atomic::Ordering::SeqCst;
    if matches!(state.as_str(), "exited 0" | "stopped") || read_offset.load(offset) != seen {
        return;
    }
    let tail = file_tail(&output, BACKGROUND_EARLY_BYTES);
    read_offset.store(fs::metadata(&output).map(|m| m.len()).unwrap_or(seen), offset);
    let tail = meccha_sys::term::decode(&tail).trim_end().to_string();
    super::registry::post_notice(&session, format!("<background-task id=\"{id}\" status=\"{state}\">\nThe background command {id} failed right after it started.\nOutput:\n{tail}\n</background-task>"));
}

/// The longest a foreground command may run.
const MAX_TIMEOUT_MS: u64 = 3_600_000;
/// Output read back from a finished command: everything up to this size,
/// beyond it the head and tail (the full text is never held in memory).
const MAX_CAPTURE_BYTES: u64 = 2 * 1024 * 1024;

/// The file's text, whole up to [`MAX_CAPTURE_BYTES`], beyond that its
/// head and tail with a marker; `true` when it was cut.
pub(super) fn read_bounded(path: &std::path::Path) -> (String, bool) {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let Ok(mut file) = fs::File::open(path) else { return (String::new(), false) };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut buf = Vec::new();
    if len <= MAX_CAPTURE_BYTES {
        let _ = file.read_to_end(&mut buf);
        return (meccha_sys::term::decode(&buf), false);
    }
    let half = MAX_CAPTURE_BYTES / 2;
    let _ = (&mut file).take(half).read_to_end(&mut buf);
    let mut text = meccha_sys::term::decode(&buf);
    text.push_str(&format!("\n[… {} bytes omitted …]\n", len - 2 * half));
    buf.clear();
    if file.seek(SeekFrom::Start(len - half)).is_ok() {
        let _ = file.read_to_end(&mut buf);
    }
    text.push_str(&meccha_sys::term::decode(&buf));
    (text, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::robustness::process::{abandon_once_running, gone_within, says_pid};
    use crate::tools::execute_tool;
    use crate::tools::tests::test_context;
    use serde_json::json;

    #[tokio::test]
    async fn an_abandoned_command_stops_with_its_children() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let marker = format!("meccha-group-test-{}", std::process::id());
        let pidfile = dir.path().join("child.pid");
        let command = format!("bash -c 'exec -a {marker} sleep 300' & {} ; wait", says_pid("$!", &pidfile));
        let input = json!({ "command": command });
        // Abandon the call (as an interrupt does) once the child is running.
        let pid = abandon_once_running(execute_tool(&ctx, "Bash", &input), &pidfile).await;
        gone_within(pid, 10);
    }

    #[tokio::test]
    async fn a_stopped_command_takes_along_children_that_left_its_group() {
        // `timeout` puts what it runs in a process group of its own, out of
        // reach of a signal to the command's group.
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let pidfile = dir.path().join("child.pid");
        let command = format!("timeout 300 bash -c '{}; exec sleep 300' | cat", says_pid("$$", &pidfile));
        let input = json!({ "command": command });
        let pid = abandon_once_running(execute_tool(&ctx, "Bash", &input), &pidfile).await;
        gone_within(pid, 10);
    }

    #[test]
    fn a_timeout_too_small_for_milliseconds_is_in_seconds() {
        assert_eq!([600, 1, 0, 999].map(timeout_in_ms), [600_000, 1_000, 0, 999_000]);
        assert_eq!([1_000, 120_000].map(timeout_in_ms), [1_000, 120_000]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_that_kills_itself_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        // The marker is this run's own: the same test may run in another
        // checkout at the same time.
        let marker = format!("unique-marker-{}-xyz", std::process::id());
        let out = execute_tool(&ctx, "Bash", &json!({"command": format!("pkill -f '{marker}'; echo {marker}")})).await;
        assert!(out.is_error);
        assert!(out.output.contains("killed by SIGTERM (15)"), "{}", out.output);
        assert!(out.output.contains("matches the shell running this command"), "{}", out.output);
    }

    #[test]
    fn live_tail_keeps_last_lines_and_progress_bar_state() {
        let raw = b"one\ntwo\n\nthree\n10%\r50%\r90%\n\x1b[32mgreen\x1b[0m\n";
        assert_eq!(output_tail(raw, 3), vec!["three", "90%", "green"]);
        assert!(output_tail(b"", 5).is_empty());
    }

    #[tokio::test]
    async fn streamed_output_is_complete() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let out = execute_tool(&ctx, "Bash", &json!({"command": "for i in 1 2 3; do echo line$i; echo err$i >&2; done"})).await;
        assert!(out.output.contains("line3") && out.output.contains("err3"), "{}", out.output);
    }

    #[tokio::test]
    async fn bash_runs_and_reports_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let out = execute_tool(&ctx, "Bash", &json!({"command": "printf 'hi' && pwd"})).await;
        assert!(!out.is_error, "{}", out.output);
        assert!(out.output.contains("hi"));
        let fail = execute_tool(&ctx, "Bash", &json!({"command": "exit 3"})).await;
        assert!(fail.is_error);
        assert!(fail.output.contains("Exit code: 3"));
        let grep = execute_tool(&ctx, "Bash", &json!({"command": "grep nomatch /dev/null"})).await;
        assert!(!grep.is_error, "{}", grep.output);
    }

    #[tokio::test]
    async fn a_background_command_that_dies_at_startup_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let failed = execute_tool(&ctx, "Bash", &json!({"command": "echo 'Address already in use' >&2; exit 1", "run_in_background": true})).await;
        assert!(failed.is_error, "{}", failed.output);
        assert!(failed.output.contains("exited 1") && failed.output.contains("Address already in use"), "{}", failed.output);
        // A long-running one still starts in the background, with its first lines.
        let server = execute_tool(&ctx, "Bash", &json!({"command": "echo listening on 8123; sleep 5", "run_in_background": true})).await;
        assert!(!server.is_error, "{}", server.output);
        assert!(server.output.starts_with("Command started in the background.") && server.output.contains("listening on 8123"), "{}", server.output);
        // The early lines are not repeated by the next BashOutput.
        let next = execute_tool(&ctx, "BashOutput", &json!({"task_id": "bg_2"})).await;
        assert!(!next.output.split("New output:").nth(1).unwrap_or("").contains("listening"), "{}", next.output);
        let _ = execute_tool(&ctx, "TaskStop", &json!({"task_id": "bg_2"})).await;
    }

    #[tokio::test]
    async fn a_kept_command_is_named_at_exit_and_not_among_those_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let ours = |mark: &str| kept_note().unwrap_or_default().lines().find(|l| l.contains(mark)).map(str::to_string);
        execute_tool(&ctx, "Bash", &json!({"command": "echo up; sleep 31.5", "run_in_background": true})).await;
        assert_eq!(ours("sleep 31.5"), None, "an ordinary one ends with Meccha");
        let kept = execute_tool(&ctx, "Bash", &json!({"command": "echo up; sleep 32.5", "run_in_background": true, "keep": true})).await;
        let line = ours("sleep 32.5").expect("named at exit");
        let pgid: i32 = line.rsplit("kill -- -").next().unwrap().parse().unwrap();
        assert!(kept.output.contains(&format!("kill -- -{pgid}")), "{}", kept.output);
        assert!(!COMMAND_GROUPS.lock().unwrap().contains(&pgid));
        for task in ["bg_1", "bg_2"] {
            execute_tool(&ctx, "TaskStop", &json!({"task_id": task})).await;
        }
        let gone = Instant::now();
        while ours("sleep 32.5").is_some() {
            assert!(gone.elapsed() < Duration::from_secs(10), "a stopped one is not named");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!stays(&json!({"command": "ls", "keep": true})), "only in the background");
    }

    #[tokio::test]
    async fn a_background_start_returns_once_the_command_has_spoken() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = test_context(dir.path());
        ctx.session_id = format!("bg-start-{}", uuid::Uuid::new_v4().simple());
        let started = Instant::now();
        let server = execute_tool(&ctx, "Bash", &json!({"command": "echo listening; sleep 30", "run_in_background": true})).await;
        assert!(server.output.contains("listening") && !server.is_error, "{}", server.output);
        assert!(started.elapsed() < Duration::from_millis(1200), "{:?}", started.elapsed());
        let _ = execute_tool(&ctx, "TaskStop", &json!({"task_id": "bg_1"})).await;
        // It spoke, went quiet, and then failed: that still reaches the agent.
        let late = execute_tool(&ctx, "Bash", &json!({"command": "echo starting; sleep 0.7; echo 'port in use' >&2; exit 1", "run_in_background": true})).await;
        assert!(late.output.starts_with("Command started in the background."), "{}", late.output);
        assert!(!crate::tools::registry::has_notices(&ctx.session_id), "a stopped command is no failure");
        tokio::time::sleep(Duration::from_millis(1000)).await;
        let told = crate::tools::registry::take_notices(&ctx.session_id).join("\n");
        assert!(told.contains("bg_2") && told.contains("exited 1") && told.contains("port in use"), "{told}");
    }

    #[tokio::test]
    async fn background_task_can_be_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let started = execute_tool(&ctx, "Bash", &json!({"command": "sleep 5", "run_in_background": true})).await;
        assert!(!started.is_error, "{}", started.output);
        assert!(started.output.contains("bg_1"), "{}", started.output);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let listed = crate::tools::list_background_tasks(&ctx.state);
        assert!(listed.contains("bg_1"));
        let stopped = execute_tool(&ctx, "TaskStop", &json!({"task_id": "bg_1"})).await;
        assert!(!stopped.is_error, "{}", stopped.output);
        assert!(stopped.output.contains("Stopped"));
    }

    #[tokio::test]
    async fn bash_output_returns_only_new_output_and_can_wait() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        // Each line comes when the test lets it, however slow the machine is.
        let cmd = "until [ -e one ]; do sleep 0.05; done; echo fir''st; until [ -e two ]; do sleep 0.05; done; echo sec''ond";
        let new_output = |out: &str| out.split("New output:").nth(1).and_then(|o| o.split("Still running").next()).unwrap_or("").to_string();
        let started = execute_tool(&ctx, "Bash", &json!({"command": cmd, "run_in_background": true})).await;
        assert!(!started.is_error, "{}", started.output);
        // Read at once, again and again, until `what` is there.
        let read_until = |what: &'static str| {
            let ctx = &ctx;
            async move {
                for _ in 0..300 {
                    let out = execute_tool(ctx, "BashOutput", &json!({"task_id": "bg_1"})).await.output;
                    if out.contains(what) {
                        return out;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                panic!("no {what:?}");
            }
        };
        std::fs::write(dir.path().join("one"), "").unwrap();
        let one = read_until("first").await;
        assert!(new_output(&one).contains("first") && one.contains("[running"), "{one}");
        // Blocks until the next line (or exit) instead of returning at once.
        let go = dir.path().join("two");
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            std::fs::write(go, "").unwrap();
        });
        let two = execute_tool(&ctx, "BashOutput", &json!({"task_id": "bg_1", "wait": 60})).await;
        assert!(new_output(&two.output).contains("second") && !new_output(&two.output).contains("first"), "{}", two.output);
        let three = read_until("[exited 0").await;
        assert!(three.contains("(no new output"), "{three}");
    }

    /// `"wait": true` names no length, but says plainly that there is to be a
    /// wait. As recorded, it was read as none at all and asked for again.
    #[tokio::test]
    async fn wait_true_waits_for_the_next_output() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        execute_tool(&ctx, "Bash", &json!({"command": "sleep 4; echo rea''dy; sleep 30", "run_in_background": true})).await;
        let seen = execute_tool(&ctx, "BashOutput", &json!({"task_id": "bg_1", "wait": true})).await;
        assert!(seen.output.contains("ready") && seen.output.contains("[running"), "{}", seen.output);
        // Not waited for: `false`, and what has ended.
        let began = std::time::Instant::now();
        let still = execute_tool(&ctx, "BashOutput", &json!({"task_id": "bg_1", "wait": false})).await;
        assert!(still.output.contains("Still running") && still.output.contains("wait: 600"), "{}", still.output);
        execute_tool(&ctx, "TaskStop", &json!({"task_id": "bg_1"})).await;
        execute_tool(&ctx, "BashOutput", &json!({"task_id": "bg_1", "wait": true})).await;
        assert!(began.elapsed() < Duration::from_secs(10), "{:?}", began.elapsed());
    }

    #[tokio::test]
    async fn background_errors_list_the_ids_that_exist() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let none = execute_tool(&ctx, "BashOutput", &json!({"task_id": "bg_9"})).await;
        assert!(none.is_error && none.output.contains("start one with Bash(run_in_background=true)"), "{}", none.output);
        execute_tool(&ctx, "Bash", &json!({"command": "sleep 30", "run_in_background": true})).await;
        let wrong = execute_tool(&ctx, "BashOutput", &json!({"task_id": "bg_9"})).await;
        assert!(wrong.output.contains("Background commands: bg_1 (running)."), "{}", wrong.output);
        let missing = execute_tool(&ctx, "BashOutput", &json!({})).await;
        assert!(missing.output.contains("bg_1 (running)"), "{}", missing.output);
        execute_tool(&ctx, "TaskStop", &json!({"task_id": "bg_1"})).await;
    }

    #[tokio::test]
    async fn huge_foreground_output_is_bounded_and_saved() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        // ~6.9 MB of output: only a bounded head/tail is read back.
        let out = execute_tool(&ctx, "Bash", &json!({"command": "seq 1 1000000"})).await;
        assert!(!out.is_error, "{}", &out.output[..200]);
        assert!(out.output.len() < 40_000, "{}", out.output.len());
        assert!(out.output.contains("[… lines "), "{}", out.output);
        assert!(out.output.contains("\n1000000\n"), "the tail is kept");
        // stdout was too large to read back whole: the raw file is kept and named.
        let footer = out.output.lines().find(|l| l.starts_with("[Meccha: stdout was ")).expect("footer");
        assert!(footer.contains("too large to read back whole") && footer.contains("Grep it, Read it with offset/limit"), "{footer}");
        let kept = footer.split("saved to ").nth(1).unwrap().split(": ").next().unwrap().trim_end_matches(':');
        assert_eq!(std::fs::metadata(kept).unwrap().len(), 6_888_896);
        assert!(out.output.trim_end().ends_with("Exit code: 0"));
        // Large but readable output: a line-exact footer with the next offset.
        let mid = execute_tool(&ctx, "Bash", &json!({"command": "seq 1 20000"})).await;
        let footer = mid.output.lines().find(|l| l.starts_with("[Meccha: output cut: showing lines 1–")).expect("footer");
        let head: usize = footer["[Meccha: output cut: showing lines 1–".len()..].split(' ').next().unwrap().replace(',', "").parse().unwrap();
        assert!(footer.contains(&format!("offset={})", head + 1)) && footer.contains("of 20,001"), "{footer}");
        let saved = footer.split("saved to ").nth(1).unwrap().split(": ").next().unwrap().trim_end_matches(':');
        let text = std::fs::read_to_string(saved).unwrap();
        // Line `head + 1` of the saved copy is the first one not shown.
        let first_hidden = text.lines().nth(head).unwrap();
        assert!(!mid.output.lines().any(|l| l == first_hidden), "{first_hidden}");
        let timed = execute_tool(&ctx, "Bash", &json!({"command": "echo partial; sleep 5", "timeout": 1000})).await;
        assert!(timed.is_error);
        assert!(timed.output.contains("timed out") && timed.output.contains("partial"), "{}", timed.output);
    }
}
