//! Layer 4: the daemon. A background process (`meccha daemon start`) that
//! runs missions with nobody at the terminal, survives the terminal closing,
//! sleeps on checkable conditions without holding a model slot, recovers
//! from crashes through a per-session journal, and reports through a digest.
//!
//! Layout (all under [`state_dir`], `<config dir>/daemon`, so
//! `MECCHA_CONFIG_DIR` moves it):
//!
//! - `daemon.lock` (flock held by the watchdog), `daemon.pid`, `daemon.sock`
//!   (the control channel), `daemon.log`
//! - `missions/<id>.json`: one durable record per mission
//! - `digests/YYYY-MM-DD.md` and `digests/.seen`
//! - `day.json`: today's spend across missions
//! - `worktrees.jsonl`: worktrees Meccha created (the only ones the janitor
//!   may prune)
//!
//! Per session (in the session's files directory): `journal.jsonl` (intent and
//! outcome per tool call, fsynced), `jobs/<id>.json` (managed long jobs),
//! `held.jsonl` (actions waiting for the human).
//!
//! The agent loop knows only a few small entry points: [`journal::run_journaled`]
//! around each tool call, [`journal::record_turn`] after each model call,
//! [`AgentHooks`] in `AppState` (waits to park on, budget pace for the turn
//! context), [`held::hold`] for approvals nobody can give, and the `Wait` tool.

pub mod breaker;
pub mod budget;
pub mod client;
pub mod digest;
pub mod held;
pub mod janitor;
pub mod jobs;
pub mod journal;
pub mod mission;
pub mod notify;
pub mod server;
pub mod supervisor;
pub mod wake;

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Where the daemon keeps its state: `<config dir>/daemon`.
pub fn state_dir() -> PathBuf {
    crate::config::config_dir().join("daemon")
}

/// The control socket: `daemon.sock` in the state directory, or, when that
/// path is too long for a Unix socket (about 108 bytes), a short path in a
/// private per-user directory named after the state directory, so every
/// client of the same state directory finds the same socket.
pub fn socket_path(state: &Path) -> PathBuf {
    let preferred = state.join("daemon.sock");
    if preferred.as_os_str().len() < 100 {
        return preferred;
    }
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|d| d.is_dir() && d.as_os_str().len() < 60)
        .unwrap_or_else(|| {
            // SAFETY: getuid has no failure mode.
            let uid = unsafe { libc::getuid() };
            PathBuf::from(format!("/tmp/meccha-{uid}"))
        });
    if !base.exists() {
        use std::os::unix::fs::DirBuilderExt as _;
        let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&base);
    }
    // Only a directory this user owns (another user could have made it).
    {
        use std::os::unix::fs::MetadataExt as _;
        // SAFETY: getuid has no failure mode.
        let uid = unsafe { libc::getuid() };
        if std::fs::metadata(&base).map(|m| m.uid() != uid).unwrap_or(true) {
            return preferred;
        }
    }
    base.join(format!("meccha-{}.sock", journal::args_hash(&serde_json::json!(state.display().to_string()))))
}

pub fn pid_path(state: &Path) -> PathBuf {
    state.join("daemon.pid")
}

pub fn lock_path(state: &Path) -> PathBuf {
    state.join("daemon.lock")
}

pub fn log_path(state: &Path) -> PathBuf {
    state.join("daemon.log")
}

pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn now_secs() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Seconds on a clock that never jumps (since this process first asked),
/// for in-memory timers: a breaker's cool-down or a crash window must not
/// stretch to days when the wall clock is set back, nor vanish when it
/// leaps ahead.
pub fn mono_secs() -> i64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_secs() as i64
}

/// Replace `path` with `bytes` so that a crash or power cut leaves either
/// the old file or the new one, never a truncated mix (see
/// [`crate::durable::write_atomic`]), keeping the previous good copy as
/// `<name>.bak`. A current JSON file that no longer parses is never copied
/// over the good backup.
pub fn write_durable(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("state");
    if let Ok(current) = std::fs::read(path) {
        let json = matches!(current.iter().find(|b| !b.is_ascii_whitespace()), Some(b'{' | b'['));
        if !json || serde_json::from_slice::<serde::de::IgnoredAny>(&current).is_ok() {
            let _ = crate::durable::write_atomic(&dir.join(format!("{name}.bak")), &current, Some(0o600));
        }
    }
    // Secrets never reach the daemon's records or digests (U5); the files
    // are the user's alone (V7).
    let redacted = std::str::from_utf8(bytes).ok().map(|text| crate::security::secrets::redact_persisted(text).into_owned());
    let bytes = redacted.as_ref().map(|t| t.as_bytes()).unwrap_or(bytes);
    crate::durable::write_atomic(path, bytes, Some(0o600)).with_context(|| format!("replacing {}", path.display()))
}

/// Read JSON written by [`write_durable`]; a damaged file falls back to its
/// `.bak` copy (and is kept as `.damaged`), never to a silent default.
pub fn read_durable<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = std::fs::read(path).ok()?;
    match serde_json::from_slice(&bytes) {
        Ok(value) => Some(value),
        Err(err) => {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("state");
            let dir = path.parent().unwrap_or(Path::new("."));
            log::warn!("{} is damaged ({err}); using the previous good copy", path.display());
            let _ = std::fs::copy(path, dir.join(format!("{name}.damaged")));
            let backup = std::fs::read(dir.join(format!("{name}.bak"))).ok()?;
            serde_json::from_slice(&backup).ok()
        }
    }
}

/// Append one JSON line and flush it to disk. A line left torn by a crash
/// stays on its own line (see [`crate::durable::append_line`]), so it
/// never takes this record down with it.
pub fn append_jsonl_synced(path: &Path, value: &impl Serialize) -> Result<()> {
    // Held actions, journals and notifications carry stand-ins, never
    // secrets (U5), in a file only the user can read (V7).
    let line = serde_json::to_string(value)?;
    let line = crate::security::secrets::redact_persisted(&line);
    if !path.exists() {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        use std::os::unix::fs::OpenOptionsExt as _;
        let _ = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(path);
    }
    crate::durable::append_line(path, &line, true)?;
    Ok(())
}

/// Every parseable line of a JSONL file (a torn or damaged line is skipped,
/// the rest are kept).
pub fn read_jsonl<T: serde::de::DeserializeOwned>(path: &Path) -> Vec<T> {
    crate::durable::read_jsonl(path)
}

// ── Processes ───────────────────────────────────────────────────────────────

/// When the process started, in clock ticks since boot (`/proc/<pid>/stat`
/// field 22). Together with the PID it names one process: a PID reused by
/// another program has a different start time.
pub fn process_start_time(pid: i32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = stat.get(stat.rfind(')')? + 1..)?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    // fields[0] is the state (field 3), so field 22 is index 19.
    fields.get(19)?.parse().ok()
}

fn process_state(pid: i32) -> Option<char> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = stat.get(stat.rfind(')')? + 1..)?;
    rest.split_whitespace().next()?.chars().next()
}

/// The process exists and is not a zombie.
pub fn pid_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 only checks that the process exists.
    let exists = unsafe { libc::kill(pid, 0) } == 0
        || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
    exists && process_state(pid) != Some('Z')
}

/// `pid` is still the very process that was recorded (alive, and started at
/// `start_time` when one was recorded and `/proc` can tell).
pub fn same_process(pid: i32, start_time: Option<u64>) -> bool {
    if !pid_alive(pid) {
        return false;
    }
    match (start_time, process_start_time(pid)) {
        (Some(recorded), Some(now)) => recorded == now,
        _ => true,
    }
}

// ── Settings ────────────────────────────────────────────────────────────────

/// `daemon` settings in config.json (all optional; see [`DaemonConfig::resolve`]
/// for the defaults).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DaemonSettings {
    /// Agents generating at once in the daemon.
    pub max_agents: Option<usize>,
    /// Supervisor window for counting crashes, in seconds.
    pub crash_window_secs: Option<u64>,
    /// First pause before a mission that stopped short of its goal tries
    /// another way; each further one is four times as long (default 60).
    pub stall_pause_secs: Option<u64>,
    /// Consecutive provider failures that open the circuit.
    pub breaker_threshold: Option<u32>,
    /// First wait before a half-open probe, in seconds (doubles, capped).
    pub breaker_cooldown_secs: Option<u64>,
    /// Model-call retries before a daemon agent gives the error back.
    pub provider_retries: Option<u32>,
    pub budget: Option<budget::BudgetSettings>,
    /// Local hour (0–23) the janitor and digest run.
    pub janitor_hour: Option<u32>,
    /// Free disk below this many MiB is warned about.
    pub disk_warn_mib: Option<u64>,
    pub notify: Option<notify::NotifySettings>,
    /// Permission mode for daemon missions (default `acceptEdits`).
    pub permission_mode: Option<crate::config::PermissionMode>,
    /// Let a mission submitted over the socket choose bypass mode without a
    /// one-time token from the terminal (default off; see
    /// `security::daemon_guard`).
    pub allow_socket_bypass: Option<bool>,
}

/// Resolved daemon settings.
#[derive(Clone, Debug)]
pub struct DaemonConfig {
    pub max_agents: usize,
    /// Nobody set a number and the service is hosted: it gets as many as it
    /// answers, beginning with `max_agents`.
    pub agents_open: bool,
    pub crash_window_secs: u64,
    pub stall_pause_secs: u64,
    pub breaker_threshold: u32,
    pub breaker_cooldown_secs: u64,
    pub provider_retries: u32,
    pub budget: budget::Budgets,
    pub janitor_hour: u32,
    pub disk_warn_mib: u64,
    pub notify: notify::NotifySettings,
    pub permission_mode: crate::config::PermissionMode,
    /// Bypass mode may be chosen over the socket without a token.
    pub allow_socket_bypass: bool,
    /// The provider is a local server (slow, shared).
    pub local: bool,
}

/// Agents generating at once on a local server: one or two share its
/// throughput (more only split the same tokens per second).
pub const LOCAL_MAX_AGENTS: usize = 2;

impl DaemonConfig {
    /// Defaults tuned for a slow shared local server (1–2 generating agents,
    /// budgets in agent-hours) and wider for hosted providers (the swarm's
    /// hosted fan-out, dollar budgets when pricing is configured).
    pub fn resolve(settings: &DaemonSettings, provider: &crate::config::ProviderConfig) -> Self {
        let local = crate::swarm::is_local_endpoint(&provider.base_url);
        let priced = provider.pricing.as_ref().map(|p| p.configured()).unwrap_or(false);
        let default_agents = if local {
            // A measured throughput curve can only lower it.
            crate::swarm::snapshot().measured.map(|m| m.k.clamp(1, LOCAL_MAX_AGENTS)).unwrap_or(LOCAL_MAX_AGENTS)
        } else {
            crate::swarm::REMOTE_DEFAULT
        };
        Self {
            max_agents: settings.max_agents.unwrap_or(default_agents).max(1),
            agents_open: settings.max_agents.is_none() && !local,
            crash_window_secs: settings.crash_window_secs.unwrap_or(supervisor::DEFAULT_WINDOW_SECS),
            stall_pause_secs: settings.stall_pause_secs.unwrap_or(60).max(1),
            breaker_threshold: settings.breaker_threshold.unwrap_or(breaker::DEFAULT_THRESHOLD).max(1),
            breaker_cooldown_secs: settings.breaker_cooldown_secs.unwrap_or(breaker::DEFAULT_COOLDOWN_SECS).max(1),
            provider_retries: settings.provider_retries.unwrap_or(3),
            budget: budget::Budgets::defaults(local, priced, settings.budget.as_ref()),
            janitor_hour: settings.janitor_hour.unwrap_or(3).min(23),
            disk_warn_mib: settings.disk_warn_mib.unwrap_or(2048),
            notify: settings.notify.clone().unwrap_or_default(),
            permission_mode: settings.permission_mode.unwrap_or(crate::config::PermissionMode::AcceptEdits),
            allow_socket_bypass: settings.allow_socket_bypass.unwrap_or(false),
            local,
        }
    }

    /// The mode a mission gets when none is asked for.
    pub fn configured_mode() -> crate::config::PermissionMode {
        let app = crate::config::load_app_config().unwrap_or_default();
        Self::from_app(&app, &crate::config::ProviderConfig::default()).permission_mode
    }

    pub fn from_app(app: &crate::config::AppConfigFile, provider: &crate::config::ProviderConfig) -> Self {
        let settings: DaemonSettings = app
            .daemon
            .as_ref()
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        Self::resolve(&settings, provider)
    }
}

// ── What a daemon agent carries in its AppState ────────────────────────────

/// Daemon state attached to an agent's `AppState`. Empty (and free) outside
/// the daemon: nothing here adds prompt text unless the daemon set it.
#[derive(Default)]
pub struct AgentHooks {
    /// The daemon mission this agent belongs to (`None` outside the daemon).
    pub mission_id: Mutex<Option<String>>,
    /// Waits the agent registered this turn; the daemon parks on them.
    pub waits: Mutex<Vec<wake::Wait>>,
    /// The root agent asked to sleep now (a `Wait` with the default
    /// `then: "park"`): its turn ends after the current batch.
    pub park_now: std::sync::atomic::AtomicBool,
    /// Budget pace for the turn context ("38% of this mission's budget used,
    /// day 2 of 7"), refreshed by the daemon before each turn.
    pub pace: Mutex<Option<String>>,
    /// Is a budget used up, this turn's spend included? Set by the daemon;
    /// asked between steps, so one long turn cannot run past a budget.
    pub spent: Mutex<Option<BudgetCheck>>,
}

/// See [`AgentHooks::spent`].
pub type BudgetCheck = Box<dyn Fn() -> bool + Send + Sync>;

impl AgentHooks {
    pub fn in_daemon(&self) -> bool {
        self.mission_id.lock().unwrap().is_some()
    }

    /// A daemon budget is used up.
    pub fn over_budget(&self) -> bool {
        self.spent.lock().unwrap_or_else(|p| p.into_inner()).as_ref().is_some_and(|spent| spent())
    }

    pub fn take_waits(&self) -> Vec<wake::Wait> {
        self.park_now.store(false, std::sync::atomic::Ordering::SeqCst);
        std::mem::take(&mut *self.waits.lock().unwrap())
    }

    pub fn has_waits(&self) -> bool {
        !self.waits.lock().unwrap().is_empty()
    }
}

/// Should the root agent's turn end now so the daemon can park it? True
/// after a parking `Wait`, and when the agent is done for now with waits
/// still registered (instead of being told to keep going).
pub fn should_park(state: &crate::tools::AppState, depth: usize, finishing: bool) -> bool {
    if depth != 0 || !state.daemon.in_daemon() {
        return false;
    }
    state.daemon.park_now.load(std::sync::atomic::Ordering::SeqCst) || (finishing && state.daemon.has_waits())
}

/// Lines for the turn context (budget pace). Empty outside the daemon.
pub fn turn_context_lines(state: &crate::tools::AppState) -> Option<String> {
    state.daemon.pace.lock().unwrap().clone().filter(|p| !p.trim().is_empty())
}

/// Every daemon wake-up is a shift (Layer 2): the context the agent wakes
/// into is rebuilt from ground truth with `shift::rebuild` (ledger with
/// evidence states re-checked, git state, measured record, open items, then
/// the last handoff labeled agent-claimed), after the daemon's own
/// "what changed while you slept" delta. Missions without a ledger get the
/// delta alone.
pub fn shift_on_wake(agent: &mut crate::agent::Agent, delta_prompt: String) -> String {
    let mut state = agent.harness_state();
    if state.mission.is_none() {
        return delta_prompt;
    }
    let handoff = state.mission.as_ref().map(|m| m.last_handoff.clone()).unwrap_or_default();
    let ground = crate::shift::rebuild(&mut state, &agent.runtime.cwd, &handoff, "daemon wake-up");
    agent.apply_harness_state(state);
    let _ = agent.persist_harness_state();
    format!("{delta_prompt}\n\n{ground}")
}

/// The raw daemon settings value from config.json, for display.
pub fn settings_value(app: &crate::config::AppConfigFile) -> Value {
    app.daemon.clone().unwrap_or(Value::Null)
}
