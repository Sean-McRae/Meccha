//! Everything outside the daemon process: `meccha daemon start|stop|status`,
//! the watchdog that keeps the daemon alive, `meccha mission <goal>`, and
//! attaching an interactive session to a running daemon.
//!
//! Process model (no systemd): `start` spawns `meccha daemon supervise` in a
//! new session (setsid: no controlling terminal, so closing the terminal
//! does not stop it), with output to `daemon.log`. The supervisor (the
//! watchdog) takes an exclusive lock on `daemon.lock`, writes `daemon.pid`,
//! and runs `meccha daemon serve` as its child, restarting it with backoff
//! when it dies (after 5 restarts in 10 minutes it says so in a notification
//! and tries on every 10 minutes). `stop` asks the daemon over the socket to
//! shut down; the watchdog sees a clean exit and exits too.

use super::mission::MissionSpec;
use anyhow::{anyhow, Context as _, Result};
use meccha_sys::ipc;
use serde_json::{json, Value};
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// One request, one response, over the control socket.
pub fn request(state_dir: &Path, body: &Value) -> Result<Value> {
    let socket = super::socket_path(state_dir);
    let stream = ipc::connect_blocking(&socket).with_context(|| format!("connecting to {}", socket.display()))?;
    exchange(stream, body)
}

/// Send `body` on a connected socket and read the one-line answer.
fn exchange(mut stream: ipc::BlockingStream, body: &Value) -> Result<Value> {
    stream.set_read_timeout(Some(Duration::from_secs(15)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    stream.write_all(format!("{body}\n").as_bytes())?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    let value: Value = serde_json::from_str(line.trim()).context("reading the daemon's answer")?;
    if value.get("ok").and_then(Value::as_bool) == Some(false) {
        return Err(Refused(value.get("error").and_then(Value::as_str).unwrap_or("the daemon refused the request").to_string()).into());
    }
    Ok(value)
}

/// The daemon answered, and its answer was no.
#[derive(Debug)]
struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// The daemon answers on its socket.
pub fn running(state_dir: &Path) -> bool {
    request(state_dir, &json!({"op": "ping"})).is_ok()
}

/// Submit a mission to the running daemon (API for `/mission`). Returns
/// the mission record as JSON.
pub fn submit(state_dir: &Path, spec: &MissionSpec) -> Result<Value> {
    submit_with_token(state_dir, spec, None)
}

/// Submit with a one-time token for bypass mode (see
/// `security::daemon_guard`).
pub fn submit_with_token(state_dir: &Path, spec: &MissionSpec, token: Option<&str>) -> Result<Value> {
    let mut body = serde_json::to_value(spec)?;
    body["op"] = json!("submit");
    if let Some(token) = token {
        body["token"] = json!(token);
    }
    let answer = request(state_dir, &body)?;
    Ok(answer["mission"].clone())
}

pub fn steer(state_dir: &Path, id: &str, text: &str) -> Result<()> {
    request(state_dir, &json!({"op": "steer", "id": id, "text": text})).map(|_| ())
}

pub fn stop_agent(state_dir: &Path, id: &str) -> Result<()> {
    request(state_dir, &json!({"op": "stop", "id": id})).map(|_| ())
}

/// Pause (or resume) every daemon mission. Returns how many changed; 0
/// when no daemon is running.
pub fn all_missions(state_dir: &Path, pause: bool) -> Result<usize> {
    if !super::socket_path(state_dir).exists() {
        return Ok(0);
    }
    let op = if pause { "pause_all" } else { "resume_all" };
    let answer = request(state_dir, &json!({"op": op}))?;
    Ok(answer["count"].as_u64().unwrap_or(0) as usize)
}

/// Background missions that need the human while no daemon runs to say what
/// for: how many, and what shows them.
pub fn waiting_unseen(state_dir: &Path) -> Option<String> {
    let n = super::mission::load_all(state_dir).iter().filter(|m| m.status == super::mission::Status::NeedsHuman).count();
    (n > 0).then(|| format!("{n} background mission{} for the daemon to run · meccha daemon start", if n == 1 { " waits" } else { "s wait" }))
}

/// What needs the human across the daemon's missions (`meccha inbox`), and
/// those missions, and what was decided in them without the user.
#[allow(clippy::type_complexity)]
pub fn attention(state_dir: &Path) -> Result<(Vec<crate::attention::Item>, Vec<crate::trail::Face>, Vec<String>)> {
    let answer = request(state_dir, &json!({"op": "attention"}))?;
    let read = |key: &str| answer[key].clone();
    Ok((serde_json::from_value(read("items")).unwrap_or_default(), serde_json::from_value(read("missions")).unwrap_or_default(), serde_json::from_value(read("decided")).unwrap_or_default()))
}

// ── Process management ─────────────────────────────────────────────────────

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
pub struct PidFile {
    pub pid: i32,
    #[serde(default)]
    pub start_time: Option<u64>,
    pub started_at: String,
}

pub fn read_pidfile(state_dir: &Path) -> Option<PidFile> {
    serde_json::from_str(&std::fs::read_to_string(super::pid_path(state_dir)).ok()?).ok()
}

/// Written when the person stops it: then it stays away until they start it.
const STOPPED: &str = "stopped";

pub fn stay_away(state_dir: &Path) -> std::io::Result<()> {
    if state_dir.is_dir() { std::fs::write(state_dir.join(STOPPED), "") } else { Ok(()) }
}

/// Whether a mission waits to go on while no daemon runs, and nobody stopped
/// it: the computer was off, or it was ended with everything else.
pub fn wants_back(state_dir: &Path) -> bool {
    use super::mission::Status;
    !state_dir.join(STOPPED).exists()
        && super::mission::load_all(state_dir).iter().any(|m| matches!(m.status, Status::Queued | Status::Running | Status::Parked))
        && !running(state_dir)
}

/// Start the daemon (detached) unless it is running. Returns its pid.
pub fn start(state_dir: &Path) -> Result<(i32, bool)> {
    if crate::incognito::on() {
        anyhow::bail!("nothing goes on after an incognito session, so this cannot be started from one; an ordinary session can");
    }
    std::fs::create_dir_all(state_dir)?;
    let _ = std::fs::remove_file(state_dir.join(STOPPED));
    if running(state_dir) {
        let pid = read_pidfile(state_dir).map(|p| p.pid).unwrap_or(0);
        return Ok((pid, false));
    }
    let exe = std::env::current_exe().context("finding the meccha binary")?;
    let log = std::fs::OpenOptions::new().create(true).append(true).open(super::log_path(state_dir))?;
    let err = log.try_clone()?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["daemon", "supervise"])
        .current_dir(state_dir)
        .stdin(std::process::Stdio::null())
        .stdout(log)
        .stderr(err);
    // Detached from this terminal: closing it does not stop the daemon.
    let mut child = meccha_sys::proc::spawn_session(&mut cmd).context("starting the daemon")?;
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        if running(state_dir) {
            // The supervisor stays running: reap it in the background if it
            // ever exits while we are still here.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            let pid = read_pidfile(state_dir).map(|p| p.pid).unwrap_or(0);
            return Ok((pid, true));
        }
        if let Ok(Some(status)) = child.try_wait() {
            // Another `start` won the race: its watchdog holds the lock and
            // is coming up. Not a failure; wait for it instead.
            if !lock_held_elsewhere(&super::lock_path(state_dir)) {
                return Err(anyhow!("the daemon exited at startup ({status}); see {}", super::log_path(state_dir).display()));
            }
            while std::time::Instant::now() < deadline {
                if running(state_dir) {
                    let pid = read_pidfile(state_dir).map(|p| p.pid).unwrap_or(0);
                    return Ok((pid, false));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(anyhow!("the daemon did not answer within 15s; see {}", super::log_path(state_dir).display()))
}

/// Stop the daemon: ask it over the socket; if it does not answer, signal
/// the recorded watchdog, but only if that PID is still the recorded one.
pub fn stop(state_dir: &Path) -> Result<bool> {
    let pidfile = read_pidfile(state_dir);
    let watchdog_alive = || pidfile.as_ref().is_some_and(|p| super::same_process(p.pid, p.start_time));
    // A daemon that took the request but whose answer did not arrive (it
    // exited first, or is hung) was running: only "nothing listening" and
    // no watchdog means it was not. Taking a lost answer for "not running"
    // reported a daemon that did stop as never having run, whenever its
    // watchdog exited before the check (a busy machine).
    let socket = super::socket_path(state_dir);
    let reached = ipc::connect_blocking(&socket).ok().map(|stream| exchange(stream, &json!({"op": "shutdown"})));
    // It answered no: that is not for this caller to override.
    if let Some(Err(err)) = &reached {
        if err.is::<Refused>() {
            return Err(anyhow!("{err}"));
        }
    }
    if !matches!(reached, Some(Ok(_))) {
        match &pidfile {
            Some(p) if watchdog_alive() => {
                // The watchdog we recorded.
                meccha_sys::proc::terminate(p.pid);
            }
            _ if reached.is_none() => return Ok(false),
            _ => {}
        }
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        if !watchdog_alive() && !running(state_dir) {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(anyhow!("the daemon did not stop within 20s"))
}

/// Whether some other process holds the watchdog's lock (taking it, if it
/// is free, only for this check).
fn lock_held_elsewhere(path: &Path) -> bool {
    flock(path).is_err()
}

fn flock(path: &Path) -> Result<std::fs::File> {
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(path)?;
    if meccha_sys::fs::try_lock(&file).is_err() {
        return Err(anyhow!("another daemon holds {}", path.display()));
    }
    Ok(file)
}

/// Restarts within [`RESTART_WINDOW`] before the watchdog tells the person
/// and tries less often.
const MAX_RESTARTS: usize = 5;
const RESTART_WINDOW: Duration = Duration::from_secs(600);

/// `meccha daemon supervise`: the watchdog. Holds the lock, runs `serve`,
/// restarts it when it dies.
pub async fn supervise() -> Result<i32> {
    let state_dir = super::state_dir();
    std::fs::create_dir_all(&state_dir)?;
    let _lock = flock(&super::lock_path(&state_dir))?;
    let me = std::process::id() as i32;
    let pidfile = PidFile { pid: me, start_time: super::process_start_time(me), started_at: super::now_iso() };
    super::write_durable(&super::pid_path(&state_dir), serde_json::to_string(&pidfile)?.as_bytes())?;
    let exe = std::env::current_exe()?;
    let mut restarts: Vec<std::time::Instant> = Vec::new();
    let mut backoff = Duration::from_secs(1);
    let mut told = false;
    let mut term = meccha_sys::proc::StopRequests::listen()?;
    let code = loop {
        let mut child = tokio::process::Command::new(&exe)
            .args(["daemon", "serve"])
            .current_dir(&state_dir)
            .stdin(std::process::Stdio::null())
            .spawn()
            .context("starting the daemon")?;
        let started = std::time::Instant::now();
        let status = tokio::select! {
            status = child.wait() => status?,
            _ = term.recv() => {
                if let Some(pid) = child.id() {
                    meccha_sys::proc::terminate(pid as i32);
                }
                let _ = tokio::time::timeout(Duration::from_secs(15), child.wait()).await;
                break 0;
            }
        };
        if status.success() {
            break 0;
        }
        eprintln!("[{}] daemon exited ({status}); restarting", super::now_iso());
        if started.elapsed() > RESTART_WINDOW {
            backoff = Duration::from_secs(1);
            told = false;
        }
        restarts.retain(|t| t.elapsed() < RESTART_WINDOW);
        restarts.push(std::time::Instant::now());
        if restarts.len() > MAX_RESTARTS {
            if !told {
                super::notify::notify(
                    super::notify::Kind::Escalation,
                    "Meccha daemon keeps crashing",
                    &format!("It crashed {} times in 10 minutes and tries again every 10 minutes; see {}", restarts.len(), super::log_path(&state_dir).display()),
                );
                told = true;
            }
            backoff = RESTART_WINDOW;
        }
        // A stop during the back-off ends the watchdog now: before, the
        // signal waited out the sleep (up to a minute), a new daemon was
        // started only to be stopped, and `daemon stop` gave up first.
        tokio::select! {
            _ = tokio::time::sleep(backoff) => {}
            _ = term.recv() => break 0,
        }
        backoff = if told { RESTART_WINDOW } else { (backoff * 2).min(Duration::from_secs(60)) };
    };
    let _ = std::fs::remove_file(super::pid_path(&state_dir));
    Ok(code)
}

// ── Attach ─────────────────────────────────────────────────────────────────

/// Ids of agents that live in the daemon (shown in this session's views).
static REMOTE: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
/// Lines to send on the attached connection (presence reports).
static OUTBOX: std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedSender<String>>> = std::sync::Mutex::new(None);

/// This session is attached to a running daemon.
pub fn attached() -> bool {
    OUTBOX.lock().unwrap_or_else(|p| p.into_inner()).is_some()
}

/// Tell the daemon whether the user is at this terminal: a daemon mission
/// that asks while someone is present gets the attended deadline.
pub fn report_presence(presence: crate::presence::Presence) {
    if let Some(tx) = OUTBOX.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
        let _ = tx.send(json!({"op": "presence", "state": presence.as_str()}).to_string());
    }
}

pub fn is_remote(id: &str) -> bool {
    REMOTE.lock().unwrap_or_else(|p| p.into_inner()).iter().any(|r| r == id)
}

/// Attach an interactive session to a running daemon: its missions and
/// their agents appear in this session's agent views (the panel's
/// background row, `/subagents`, the live session view) exactly like local
/// agents, and what the user types in an agent's view (or a stop) is sent to
/// the daemon. One that was cut off with work left (the computer was
/// restarted) is started again first. Returns false when no daemon is to run.
pub fn attach(state: std::sync::Arc<crate::tools::AppState>) -> bool {
    let state_dir = super::state_dir();
    let there = super::socket_path(&state_dir).exists() && running(&state_dir);
    if !there && !cut_off(&state_dir) {
        return false;
    }
    tokio::spawn(async move {
        if !there {
            let dir = state_dir.clone();
            match tokio::task::spawn_blocking(move || start(&dir)).await {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => return log::warn!("the daemon could not go on with its missions: {err:#}"),
                Err(_) => return,
            }
        }
        attach_loop(state_dir, state).await
    });
    true
}

/// Whether the daemon ended without being told to, with missions that would
/// still be at work. A stop by the person takes the pid file away.
fn cut_off(state_dir: &Path) -> bool {
    use super::mission::Status;
    read_pidfile(state_dir).is_some_and(|p| !super::same_process(p.pid, p.start_time))
        && super::mission::load_all(state_dir).iter().any(|m| matches!(m.status, Status::Queued | Status::Running | Status::Parked))
}

fn merge(state: &crate::tools::AppState, records: Vec<crate::tools::SubagentRecord>) {
    let ids: Vec<String> = records.iter().map(|r| r.id.clone()).collect();
    let mut local = state.subagents.lock().unwrap();
    let old: Vec<String> = std::mem::replace(&mut *REMOTE.lock().unwrap_or_else(|p| p.into_inner()), ids.clone());
    local.retain(|r| !old.contains(&r.id) || ids.contains(&r.id));
    for record in records {
        let changed = match local.iter_mut().find(|r| r.id == record.id) {
            Some(existing) => {
                let changed = existing.status != record.status
                    || existing.entries.len() != record.entries.len()
                    || existing.entries.last().map(|e| e.text.len()) != record.entries.last().map(|e| e.text.len());
                *existing = record.clone();
                changed
            }
            None => {
                local.push(record.clone());
                true
            }
        };
        if changed {
            // Only screens someone opened; the rest are laid out when opened.
            crate::render::screen::sync_remote(&record);
        }
    }
}

async fn attach_loop(state_dir: PathBuf, state: std::sync::Arc<crate::tools::AppState>) {
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
    let Ok(stream) = ipc::Stream::connect(&super::socket_path(&state_dir)).await else { return };
    let (read, mut write) = stream.into_split();
    if write.write_all(b"{\"op\":\"subscribe\"}\n").await.is_err() {
        return;
    }
    let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    *OUTBOX.lock().unwrap_or_else(|p| p.into_inner()) = Some(out_tx);
    let writer = tokio::spawn(async move {
        while let Some(line) = out_rx.recv().await {
            if write.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                break;
            }
        }
    });
    // Forward what the user types into a daemon agent's view, and stops.
    let forward_dir = state_dir.clone();
    let forwarder = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let ids: Vec<String> = REMOTE.lock().unwrap_or_else(|p| p.into_inner()).clone();
            for id in ids {
                for text in crate::agent_control::drain_steers(&id) {
                    let dir = forward_dir.clone();
                    let id = id.clone();
                    let text = crate::input::expand_pastes(&text);
                    let _ = tokio::task::spawn_blocking(move || steer(&dir, &id, &text)).await;
                }
                if crate::agent_control::is_stopped(&id) {
                    crate::agent_control::begin(&id);
                    let dir = forward_dir.clone();
                    let id = id.clone();
                    let _ = tokio::task::spawn_blocking(move || stop_agent(&dir, &id)).await;
                }
            }
        }
    });
    let mut lines = tokio::io::BufReader::new(read).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(value) = serde_json::from_str::<Value>(&line) else { continue };
        match value.get("type").and_then(Value::as_str) {
            Some("records") => {
                if let Ok(records) = serde_json::from_value(value["records"].clone()) {
                    merge(&state, records);
                }
                if let Some(faces) = value.get("missions") {
                    crate::attention::set_remote_faces(serde_json::from_value(faces.clone()).unwrap_or_default());
                }
                // What needs the human there joins this session's model.
                if let Some(items) = value.get("attention") {
                    crate::attention::set_remote(serde_json::from_value(items.clone()).unwrap_or_default());
                }
            }
            Some("notify") => {
                // The REPL notifies through the terminal, presence-aware,
                // from the attention items; a mission's end comes here.
                if crate::alerts::configured() {
                    if value["kind"].as_str() == Some("mission_done") {
                        let goal = value["body"].as_str().unwrap_or("");
                        let first = goal.lines().next().unwrap_or("");
                        crate::alerts::mission_finished(goal, &crate::attention::short_goal(goal), &format!("Done · {first}"));
                    }
                } else if value["bell"].as_bool().unwrap_or(true) {
                    super::notify::ring_bell();
                }
            }
            _ => {}
        }
    }
    forwarder.abort();
    writer.abort();
    *OUTBOX.lock().unwrap_or_else(|p| p.into_inner()) = None;
    crate::attention::set_remote(Vec::new());
    crate::attention::set_remote_faces(Vec::new());
    // The daemon went away: its agents leave the views.
    merge(&state, Vec::new());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_comes_back_for_a_waiting_mission_unless_the_person_stopped_it() {
        use crate::daemon::mission::{save, MissionRecord, MissionSpec, Status};
        let dir = tempfile::tempdir().unwrap();
        assert!(!super::wants_back(dir.path()), "nothing waits");
        let mut record = MissionRecord::new(&MissionSpec { goal: "every Monday".into(), cwd: dir.path().into(), ..Default::default() });
        record.status = Status::Parked;
        save(dir.path(), &record).unwrap();
        assert!(super::wants_back(dir.path()));
        super::stay_away(dir.path()).unwrap();
        assert!(!super::wants_back(dir.path()), "they stopped it");
        std::fs::remove_file(dir.path().join(super::STOPPED)).unwrap();
        record.status = Status::NeedsHuman;
        save(dir.path(), &record).unwrap();
        assert!(!super::wants_back(dir.path()), "it waits for them, not for time");
    }

    #[test]
    fn a_daemon_whose_answer_to_stop_is_lost_still_counts_as_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().to_path_buf();
        let socket = super::super::socket_path(&state);
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let mut listener = runtime.block_on(async { ipc::Listener::bind(&socket) }).unwrap();
        // Its watchdog has already exited (the pid file names no live
        // watchdog), as happens when the daemon's exit wins the race.
        std::fs::write(super::super::pid_path(&state), r#"{"pid":2147483000,"start_time":1,"started_at":""}"#).unwrap();
        let daemon = runtime.spawn(async move {
            use tokio::io::AsyncBufReadExt as _;
            let (read, write) = listener.accept().await.unwrap().into_split();
            let mut read = tokio::io::BufReader::new(read);
            let mut line = String::new();
            read.read_line(&mut line).await.unwrap();
            // It shuts down and exits before its answer is written.
            let _ = std::fs::remove_file(&socket);
            drop((read, write, listener));
            line
        });
        assert!(stop(&state).unwrap(), "a daemon that received the request was running");
        assert!(runtime.block_on(daemon).unwrap().contains("shutdown"));
        // Nothing listening and no watchdog: not running.
        assert!(!stop(&state).unwrap());
    }

    #[test]
    fn work_cut_off_by_a_restart_of_the_computer_is_taken_up_again() {
        use super::super::mission::{save, MissionRecord, Status};
        let dir = tempfile::tempdir().unwrap();
        let gone = r#"{"pid":2147483000,"start_time":1,"started_at":""}"#;
        std::fs::write(super::super::pid_path(dir.path()), gone).unwrap();
        assert!(!cut_off(dir.path()), "nothing left to do");
        let mut record = MissionRecord::new(&MissionSpec { goal: "Tidy the archive".into(), cwd: dir.path().into(), ledger: true, ..Default::default() });
        for (status, goes_on) in [(Status::Running, true), (Status::Parked, true), (Status::Queued, true), (Status::Done, false), (Status::Stopped, false), (Status::NeedsHuman, false)] {
            record.status = status;
            save(dir.path(), &record).unwrap();
            assert_eq!(cut_off(dir.path()), goes_on, "{status:?}");
        }
        record.status = Status::Parked;
        save(dir.path(), &record).unwrap();
        // The person stopped it: it stays stopped.
        std::fs::remove_file(super::super::pid_path(dir.path())).unwrap();
        assert!(!cut_off(dir.path()));
    }

    #[test]
    fn remote_records_are_merged_and_dropped_with_the_daemon() {
        let state = crate::tools::AppState::default();
        let record = |id: &str| crate::tools::SubagentRecord {
            id: id.into(),
            agent_type: "mission".into(),
            description: "d".into(),
            model: "m".into(),
            parent_id: String::new(),
            status: "running".into(),
            started_at: String::new(),
            duration_ms: 0,
            turns: 0,
            tool_calls: 0,
            thinking: String::new(),
            report: String::new(),
            entries: Vec::new(),
            prompt: String::new(),
            session_dir: String::new(),
            called: String::new(),
        };
        state.subagents.lock().unwrap().push(record("local-1"));
        merge(&state, vec![record("attach-test-m1"), record("attach-test-s1")]);
        assert_eq!(state.subagents.lock().unwrap().len(), 3);
        assert!(is_remote("attach-test-m1"));
        merge(&state, vec![record("attach-test-m1")]);
        assert_eq!(state.subagents.lock().unwrap().len(), 2);
        merge(&state, Vec::new());
        let left: Vec<String> = state.subagents.lock().unwrap().iter().map(|r| r.id.clone()).collect();
        assert_eq!(left, vec!["local-1".to_string()]);
    }
}
