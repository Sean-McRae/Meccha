//! The contract's process-global state `S`, its four locks,
//! `OBSERVER_NOTE` and the user-agent cache, as one shared struct.
//!
//! Fields every package reads live here in typed groups, each behind its
//! own `std::sync::Mutex` (never held across an await). State that belongs to
//! one package lives in that package's own struct, fetched with
//! [`DaemonState::ext`], so no package has to edit this file:
//!
//! ```ignore
//! #[derive(Default)]
//! pub struct DomState { /* the dom package's synthetic table, ... */ }
//! let dom = state.ext::<DomState>(); // Arc<DomState>, created on first use
//! ```
//!
//! Times are `time.time()`-style seconds since the epoch ([`now`]).

use super::launch::LaunchConfig;
use super::session::{Browser, BrowserInstance};
use indexmap::IndexMap;
use serde_json::Value;
use std::any::{Any, TypeId};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// `time.time()`.
pub fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// The contract's file layout under `DATA_DIR`.
#[derive(Debug, Clone)]
pub struct Paths {
    pub data_dir: PathBuf,
    /// `session.har` (the default `har` of /start)
    pub default_har: PathBuf,
    /// `files` (browser-use FileSystem base; its data dir is
    /// `files/browseruse_agent_data`)
    pub fs_dir: PathBuf,
    /// `latency.jsonl`
    pub latency_log: PathBuf,
    /// `memory.json`
    pub memory: PathBuf,
    /// `downloads`
    pub downloads: PathBuf,
}

impl Paths {
    pub fn new(data_dir: PathBuf) -> Self {
        Paths {
            default_har: data_dir.join("session.har"),
            fs_dir: data_dir.join("files"),
            latency_log: data_dir.join("latency.jsonl"),
            // Kept for later sessions, which have a data dir of their own.
            memory: if data_dir == super::launch::default_data_dir() { super::launch::shared_data_dir() } else { data_dir.clone() }
                .join("memory.json"),
            downloads: data_dir.join("downloads"),
            data_dir,
        }
    }
    /// `FS_DIR/browseruse_agent_data`.
    pub fn file_system_data_dir(&self) -> PathBuf {
        self.fs_dir.join("browseruse_agent_data")
    }
}

/// The session part of `S`.
#[derive(Debug, Default)]
pub struct SessionState {
    /// `S['session']`: the live browser of the current /start, if any.
    pub instance: Option<Arc<BrowserInstance>>,
    /// `S['har']`: HAR path of the current (or last) session; `None` = none.
    pub har: Option<String>,
    /// `S['last_url']`.
    pub last_url: Option<String>,
    /// `S['last_proxy']`: the raw proxy value the last start used.
    pub last_proxy: Option<Value>,
    /// `S['last_action_signal']`.
    pub last_action_signal: Option<String>,
    /// `S['browser_dead']`.
    pub browser_dead: bool,
    /// `S['user_data_dir']`.
    pub user_data_dir: Option<PathBuf>,
    /// `S['owned_profile_dir']`.
    pub owned_profile_dir: Option<PathBuf>,
}

/// The owner-lock part of `S` (the control package `control::lock` drives it).
#[derive(Debug, Default, Clone)]
pub struct OwnerState {
    pub owner: Option<String>,
    pub co_drivers: BTreeSet<String>,
    pub owner_since: Option<f64>,
    pub owner_last_seen: Option<f64>,
    pub owner_last_beat: Option<f64>,
    pub owner_beats: u64,
}

/// `S['visual']` (`_fresh_visual()`).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct VisualState {
    pub fp: Option<String>,
    pub unchanged_shots: u64,
    pub acts: u64,
    pub acts_at_change: u64,
}

/// `OBSERVER_NOTE`.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ObserverNote {
    pub text: Option<String>,
    pub ts: Option<f64>,
    pub delivered: bool,
}

/// The contract's asyncio locks (non-reentrant; tokio mutexes, held across awaits).
#[derive(Default)]
pub struct Locks {
    /// `_session_lock`: /start and /stop.
    pub session: tokio::sync::Mutex<()>,
    /// `_state_fetch_lock`: /state.
    pub state_fetch: tokio::sync::Mutex<()>,
    /// `_act_lock`: /act dispatch, /handoff transfer, kill.
    pub act: tokio::sync::Mutex<()>,
    /// `_screencast_lock`: screencast start/stop transitions only.
    pub screencast: tokio::sync::Mutex<()>,
}

pub const CONSOLE_LOG_MAX: usize = 1000;
pub const HISTORY_MAX: usize = 500;

/// Everything the contract daemon kept in module globals.
pub struct DaemonState {
    /// Owns the Chrome process (lazy; /start drives it).
    pub browser: Arc<Browser>,
    pub paths: Paths,
    pub locks: Locks,
    pub session: Mutex<SessionState>,
    pub owner: Mutex<OwnerState>,
    pub visual: Mutex<VisualState>,
    pub observer_note: Mutex<ObserverNote>,
    /// `S['console_log']`, bounded to 1000 (the net package fills it).
    pub console_log: Mutex<VecDeque<Value>>,
    /// `S['history']`, bounded to 500 (the control package fills it).
    pub history: Mutex<VecDeque<Value>>,
    /// `S['memory']`: `None` until lazily loaded from `memory.json`.
    pub memory: Mutex<Option<IndexMap<String, Value>>>,
    /// `_UA_CACHE`: chrome path -> headless user agent.
    pub ua_cache: Mutex<HashMap<PathBuf, Option<String>>>,
    ext: Mutex<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
}

impl DaemonState {
    pub fn new(browser: Arc<Browser>) -> Arc<Self> {
        let paths = Paths::new(browser.config().data_dir.clone());
        super::net::files::install(&browser);
        Arc::new(DaemonState {
            browser,
            paths,
            locks: Locks::default(),
            session: Mutex::new(SessionState::default()),
            owner: Mutex::new(OwnerState::default()),
            visual: Mutex::new(VisualState::default()),
            observer_note: Mutex::new(ObserverNote::default()),
            console_log: Mutex::new(VecDeque::with_capacity(64)),
            history: Mutex::new(VecDeque::with_capacity(64)),
            memory: Mutex::new(None),
            ua_cache: Mutex::new(HashMap::new()),
            ext: Mutex::new(HashMap::new()),
        })
    }

    /// For tests: a state over a browser that is never launched unless used.
    pub fn for_config(config: LaunchConfig) -> Arc<Self> {
        Self::new(Browser::new(config))
    }

    /// A package's own state, created with `Default` on first use.
    pub fn ext<T: Default + Send + Sync + 'static>(&self) -> Arc<T> {
        let mut map = self.ext.lock().unwrap();
        let entry = map
            .entry(TypeId::of::<T>())
            .or_insert_with(|| Arc::new(T::default()) as Arc<dyn Any + Send + Sync>)
            .clone();
        drop(map);
        entry
            .downcast::<T>()
            .unwrap_or_else(|_| unreachable!("TypeId keys are unique"))
    }

    /// `S['session']`, if live.
    pub fn instance(&self) -> Option<Arc<BrowserInstance>> {
        self.session.lock().unwrap().instance.clone()
    }

    /// Append to `S['console_log']` (drops the oldest past 1000).
    pub fn push_console(&self, entry: Value) {
        push_bounded(&self.console_log, entry, CONSOLE_LOG_MAX);
    }

    /// Append to `S['history']` (drops the oldest past 500).
    pub fn push_history(&self, record: Value) {
        push_bounded(&self.history, record, HISTORY_MAX);
    }
}

fn push_bounded(q: &Mutex<VecDeque<Value>>, v: Value, max: usize) {
    let mut q = q.lock().unwrap();
    if q.len() >= max {
        q.pop_front();
    }
    q.push_back(v);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct MyPackageState {
        hits: Mutex<u32>,
    }

    #[test]
    fn ext_is_per_type_and_shared() {
        let st = DaemonState::for_config(LaunchConfig::default());
        *st.ext::<MyPackageState>().hits.lock().unwrap() += 1;
        *st.ext::<MyPackageState>().hits.lock().unwrap() += 1;
        assert_eq!(*st.ext::<MyPackageState>().hits.lock().unwrap(), 2);
        assert!(!st.browser.is_running());
        assert!(st.paths.memory.ends_with("meccha-browser/memory.json"), "outlives the session");
    }

    #[test]
    fn bounded_logs() {
        let st = DaemonState::for_config(LaunchConfig::default());
        for i in 0..1005 {
            st.push_console(Value::from(i));
        }
        let log = st.console_log.lock().unwrap();
        assert_eq!(log.len(), 1000);
        assert_eq!(log.front(), Some(&Value::from(5)));
    }
}
