//! Daemon socket hardening (U13, fixes V9). The control socket lives in a
//! state directory only this user can enter (`0700`), the socket is
//! `0600`, and every connection's peer is checked with `SO_PEERCRED`:
//! another user is refused. A peer that is a shell inside a Meccha agent
//! (its environment carries `MECCHA_SESSION_ID`) keeps its capabilities,
//! but its steers are tagged as not typed by the human, and it cannot
//! choose bypass mode for a mission. Bypass through the socket needs the
//! user's own say: their daemon config (`permissionMode` or
//! `allowSocketBypass`), or a one-time token the interactive `meccha
//! mission` mints at their terminal.

use crate::config::PermissionMode;
use serde_json::Value;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Who is on the other end of a connection.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Peer {
    pub uid: Option<u32>,
    /// It runs as the daemon's own user, as far as the system tells.
    pub same_user: bool,
    pub pid: Option<i32>,
    /// The agent session whose shell this is, if any.
    pub agent_session: Option<String>,
}

impl Peer {
    pub fn of(stream: &meccha_sys::ipc::Stream) -> Peer {
        let caller = stream.caller();
        Peer { uid: caller.uid, same_user: caller.same_user, pid: caller.pid, agent_session: caller.pid.and_then(agent_session_of) }
    }

    /// The same user as the daemon (an unknown peer is refused).
    pub fn same_user(&self) -> bool {
        self.same_user
    }

    pub fn describe(&self) -> String {
        match (&self.agent_session, self.pid) {
            (Some(session), Some(pid)) => format!("a shell in Meccha session {session} (pid {pid})"),
            (_, Some(pid)) => format!("pid {pid}"),
            _ => "an unknown process".to_string(),
        }
    }
}

/// The Meccha session a process works for: one that carries
/// `MECCHA_SESSION_ID`, or was started (however deep) by a process that
/// does or by a running Meccha itself. The environment alone would miss a
/// monitor, a REPL, a polled command or `env -u`. (Linux and Windows; other
/// systems report none. A process that both drops the variable and detaches
/// from its parents is not recognised: same user, same rights.)
pub fn agent_session_of(pid: i32) -> Option<String> {
    if let Some(session) = session_in_environ(pid) {
        return Some(session);
    }
    let mut at = parent_of(pid)?;
    for _ in 0..64 {
        if at <= 1 {
            return None;
        }
        if let Some(session) = session_in_environ(at) {
            return Some(session);
        }
        if at == std::process::id() as i32 || hosts_agents(at) {
            return Some(format!("in process {at}"));
        }
        at = parent_of(at)?;
    }
    None
}

/// [`agent_session_of`] this process: who a command acting without the
/// daemon is run by.
pub fn own_agent_session() -> Option<String> {
    // Its own environment is known on every system.
    std::env::var("MECCHA_SESSION_ID").ok().filter(|s| !s.is_empty()).or_else(|| agent_session_of(std::process::id() as i32))
}

/// Refuse a decision that is the user's own when an agent's shell asks.
pub fn refuse_from_agent(what: &str) -> Result<(), String> {
    let Some(session) = own_agent_session() else { return Ok(()) };
    super::audit::record("refused-from-agent", what, &format!("session {session}"), "");
    Err(format!("Refused: a shell inside Meccha session {session} cannot {what} for the user. They can do it in their own terminal."))
}

/// In the environment of an agent's shells: what its session may do.
pub const RIGHTS: &str = "MECCHA_SESSION_RIGHTS";

/// The mode of a session, for the shells it starts, sealed: a Meccha started
/// in one of them believes it.
pub fn rights(session_id: &str, mode: PermissionMode) -> (String, String) {
    let seal = crate::talk::auth::seal("session-rights", &format!("{session_id}\0{mode}")).unwrap_or_default();
    (RIGHTS.to_string(), format!("{mode}.{seal}"))
}

fn proven(session_id: &str, said: &str) -> Option<PermissionMode> {
    let (mode, seal) = said.split_once('.')?;
    crate::talk::auth::sealed("session-rights", &format!("{session_id}\0{mode}"), seal).then(|| mode.parse().ok())?
}

/// What this Meccha may do at most, where an agent's shell started it: what
/// that session may. One that does not prove what it may, asks.
fn most() -> Option<PermissionMode> {
    static MOST: OnceLock<Option<PermissionMode>> = OnceLock::new();
    if cfg!(test) {
        return None;
    }
    *MOST.get_or_init(|| {
        own_agent_session()?;
        let var = |name: &str| std::env::var(name).unwrap_or_default();
        Some(proven(&var("MECCHA_SESSION_ID"), &var(RIGHTS)).unwrap_or(PermissionMode::Default))
    })
}

static MISSIONS: AtomicBool = AtomicBool::new(false);

/// This process is the daemon: it works for whoever hands in a mission, and
/// looks at each of them ([`check_submit`]), not at who started it.
pub fn serves_missions() {
    MISSIONS.store(true, Ordering::SeqCst);
}

/// An agent's shell started this Meccha, and its session asks: then so does
/// this one, and what widens it comes only from the person's own settings.
pub fn held_back() -> bool {
    most().is_some_and(|most| most != PermissionMode::BypassPermissions)
}

/// How much happens without a question.
fn freedom(mode: PermissionMode) -> u8 {
    match mode {
        PermissionMode::Plan | PermissionMode::DontAsk => 0,
        PermissionMode::Default => 1,
        PermissionMode::AcceptEdits => 2,
        PermissionMode::Sandbox => 3,
        PermissionMode::BypassPermissions => 4,
    }
}

fn capped(mode: PermissionMode, most: Option<PermissionMode>) -> PermissionMode {
    most.filter(|most| freedom(mode) > freedom(*most)).unwrap_or(mode)
}

/// `mode`, or the most this Meccha may.
pub fn at_most(mode: PermissionMode) -> PermissionMode {
    if MISSIONS.load(Ordering::SeqCst) { mode } else { capped(mode, most()) }
}

use meccha_sys::proc::parent as parent_of;

/// `pid` is a Meccha that runs agents: the same program as this one (an
/// updated binary reads as ` (deleted)`).
fn hosts_agents(pid: i32) -> bool {
    let name = |path: std::path::PathBuf| path.file_name().map(|n| n.to_string_lossy().trim_end_matches(" (deleted)").to_string());
    let theirs = meccha_sys::proc::program(pid).and_then(name);
    theirs.is_some() && theirs == std::env::current_exe().ok().and_then(name)
}

fn session_in_environ(pid: i32) -> Option<String> {
    meccha_sys::proc::variable(pid, "MECCHA_SESSION_ID").filter(|s| !s.is_empty())
}

/// Whether a submit may run with what it asks for. Letting commands run
/// without asking is the user's to say, never an agent's shell's. Bypass needs the
/// user's own config or a one-time token from their terminal, and never
/// comes from an agent's shell.
pub fn check_submit(request: &Value, peer: &Peer, config_mode_is_bypass: bool, allow_socket_bypass: bool, state_dir: &Path) -> Result<(), String> {
    if peer.agent_session.is_some() && request.get("allow_commands").and_then(Value::as_bool) == Some(true) {
        return Err("a shell inside a Meccha session cannot allow a mission's commands for the user; they can, in their own terminal, with `meccha mission --allow-commands`".into());
    }
    let full = request.get("full_autonomy").and_then(Value::as_bool) == Some(true);
    if full && peer.agent_session.is_some() {
        return Err("full autonomy cannot be switched on from inside a Meccha session's shell; the person starts such a mission in their own terminal with `meccha mission --autonomy full`".into());
    }
    let mode = request.get("permission_mode").and_then(Value::as_str).unwrap_or("");
    if mode != "bypassPermissions" && !full {
        return Ok(());
    }
    if peer.agent_session.is_some() {
        return Err("bypass mode cannot be chosen from inside a Meccha session's shell; start the mission yourself with `meccha mission --mission-mode bypassPermissions`".into());
    }
    if config_mode_is_bypass && !full || allow_socket_bypass {
        return Ok(());
    }
    let token = request.get("token").and_then(Value::as_str).unwrap_or("");
    if consume_token(state_dir, token) {
        return Ok(());
    }
    if full {
        return Err("full autonomy through the daemon socket needs your say: run `meccha mission --autonomy full` at your terminal, or switch it on in /config".into());
    }
    Err("bypass mode through the daemon socket needs your say: run `meccha mission --mission-mode bypassPermissions` at your terminal, or set daemon.allowSocketBypass in your config".into())
}

const TOKEN_DIR: &str = "tokens";

/// A one-time token for one bypass submit (minted by the interactive CLI).
pub fn mint_token(state_dir: &Path) -> Option<String> {
    let dir = state_dir.join(TOKEN_DIR);
    std::fs::create_dir_all(&dir).ok()?;
    super::paths::make_private(&dir);
    let token = uuid::Uuid::new_v4().simple().to_string();
    let path = dir.join(&token);
    std::fs::write(&path, chrono::Utc::now().to_rfc3339()).ok()?;
    super::paths::make_private(&path);
    Some(token)
}

/// Use a token once; tokens older than ten minutes are void.
pub fn consume_token(state_dir: &Path, token: &str) -> bool {
    if token.len() != 32 || !token.chars().all(|c| c.is_ascii_hexdigit()) {
        return false;
    }
    let path = state_dir.join(TOKEN_DIR).join(token);
    let fresh = std::fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age < Duration::from_secs(600));
    std::fs::remove_file(&path).is_ok() && fresh
}

/// Answers and held-action decisions are the human's own: never taken from
/// an agent's shell (the rule Talk applies, `talk::cli::refuse_as_human_from`).
pub fn check_human(op: &str, peer: &Peer) -> Result<(), String> {
    match &peer.agent_session {
        Some(session) if matches!(op, "answer" | "held") => {
            Err(format!("Refused: a shell inside Meccha session {session} cannot answer or approve for the user. It stays with them (ctrl+g, /inbox, or `meccha inbox` in their own terminal)."))
        }
        _ => Ok(()),
    }
}

/// A steer from an agent's shell is not the human's voice.
pub fn tag_steer(text: &str, peer: &Peer) -> String {
    match &peer.agent_session {
        Some(session) => format!("{} {session}, not typed by the user] {text}", crate::mission::FROM_AN_AGENT),
        None => text.to_string(),
    }
}

/// A sliding-window limit on requests per connection.
pub struct RateLimit {
    window: Duration,
    max: usize,
    seen: Mutex<VecDeque<Instant>>,
}

impl RateLimit {
    pub fn new(max: usize, window: Duration) -> Self {
        Self { window, max, seen: Mutex::new(VecDeque::new()) }
    }

    /// Count one request; `false` when over the limit.
    pub fn allow(&self) -> bool {
        let mut seen = self.seen.lock().unwrap_or_else(|p| p.into_inner());
        let now = Instant::now();
        while seen.front().is_some_and(|t| now.duration_since(*t) > self.window) {
            seen.pop_front();
        }
        if seen.len() >= self.max {
            return false;
        }
        seen.push_back(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn v9_peers_are_identified_and_bypass_needs_the_users_say() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("s.sock");
        let mut listener = meccha_sys::ipc::Listener::bind(&socket).unwrap();
        let (a, _b) = tokio::join!(listener.accept(), meccha_sys::ipc::Stream::connect(&socket));
        let a = a.unwrap();
        // (The test may itself run in a Meccha shell: judged as the user.)
        let peer = Peer { agent_session: None, ..Peer::of(&a) };
        assert!(peer.same_user(), "{peer:?}");
        let stranger = Peer { same_user: false, ..Default::default() };
        assert!(!stranger.same_user());
        let state = tempfile::tempdir().unwrap();
        let bypass = json!({"op": "submit", "permission_mode": "bypassPermissions"});
        assert!(check_submit(&json!({"op": "submit", "permission_mode": "acceptEdits"}), &peer, false, false, state.path()).is_ok());
        assert!(check_submit(&bypass, &peer, false, false, state.path()).is_err());
        assert!(check_submit(&bypass, &peer, true, false, state.path()).is_ok());
        // A token from the terminal works once.
        let token = mint_token(state.path()).unwrap();
        let with_token = json!({"op": "submit", "permission_mode": "bypassPermissions", "token": token});
        assert!(check_submit(&with_token, &peer, false, false, state.path()).is_ok());
        assert!(check_submit(&with_token, &peer, false, false, state.path()).is_err());
        // An agent's shell never chooses bypass, and its steers are tagged.
        let agent = Peer { agent_session: Some("s1".into()), ..peer.clone() };
        assert!(check_submit(&bypass, &agent, true, true, state.path()).is_err());
        let full = json!({"op": "submit", "full_autonomy": true});
        assert!(check_submit(&full, &agent, true, true, state.path()).is_err());
        assert!(check_submit(&full, &peer, true, false, state.path()).is_err(), "bypass that is configured is another choice");
        let token = mint_token(state.path()).unwrap();
        assert!(check_submit(&json!({"op": "submit", "full_autonomy": true, "token": token}), &peer, false, false, state.path()).is_ok());
        assert!(tag_steer("push now", &agent).contains("not typed by the user"));
        assert_eq!(tag_steer("hi", &peer), "hi");
        // Nor does it answer or approve in the user's place; looking is fine.
        assert!(check_human("held", &agent).is_err() && check_human("answer", &agent).is_err());
        assert!(check_human("attention", &agent).is_ok() && check_human("held", &peer).is_ok());
        let limit = RateLimit::new(2, Duration::from_secs(60));
        assert!(limit.allow() && limit.allow() && !limit.allow());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_session_from_an_agents_shell_may_what_that_session_may() {
        use PermissionMode::*;
        for (wanted, most, gets) in [(BypassPermissions, Default, Default), (AcceptEdits, Default, Default), (Default, Default, Default), (Plan, Default, Plan), (Sandbox, AcceptEdits, AcceptEdits), (Default, Plan, Plan), (BypassPermissions, BypassPermissions, BypassPermissions)] {
            assert_eq!(capped(wanted, Some(most)), gets, "{wanted} from {most}");
        }
        assert_eq!(capped(BypassPermissions, None), BypassPermissions);
        // What it may is proven by a seal over its own name and mode.
        let (_, said) = rights("s1", BypassPermissions);
        assert_eq!((proven("s1", &said), proven("s2", &said)), (Some(BypassPermissions), None));
        let (_, asks) = rights("s1", Default);
        assert_eq!(proven("s1", &asks.replace("default", "bypassPermissions")), None);
        assert_eq!((proven("s1", "bypassPermissions"), proven("s1", "")), (None, None));
    }

    #[cfg(unix)]
    #[test]
    fn a_process_started_by_an_agent_is_known_without_its_environment() {
        // What a monitor, a REPL or a check runs carries no session id.
        let mut child = std::process::Command::new("bash").args(["-c", "sleep 20 & echo $!; wait"]).env_remove("MECCHA_SESSION_ID").stdout(std::process::Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(child.stdout.take().unwrap()), &mut line).unwrap();
        let grandchild: i32 = line.trim().parse().unwrap();
        let found = agent_session_of(grandchild);
        // SAFETY: the process this test started.
        unsafe { libc::kill(grandchild, libc::SIGKILL) };
        let _ = child.wait();
        assert!(found.is_some(), "started below a process that runs agents");
        assert!(agent_session_of(1).is_none());
    }
}
