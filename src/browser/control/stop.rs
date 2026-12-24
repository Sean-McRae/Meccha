//! Teardown (Part A §18 `/stop`, §19): `/stop` always finishes, the engine
//! kill is bounded (20 s, then SIGKILL by `--user-data-dir`), the owned
//! profile directory is removed, and a daemon that starts after a crash
//! sweeps what its predecessor left behind.

use super::super::daemon_state::DaemonState;
use super::super::dispatch::{Request, Response};
use super::super::launch::{kill_chrome_using, sweep_orphan_profiles, PERSISTENT_SUBDIR};
use super::super::pyfmt::py_float_str;
use super::{ControlState, ProfileNaming, Wiring};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// pyris: `_kill_session_bounded`'s default.
pub const KILL_TIMEOUT_S: f64 = 20.0;

/// pyris: `_OWNED_PROFILE_MARKER` for a daemon on `port`.
pub fn owned_profile_marker(port: u16) -> String {
    format!("browser-use-user-data-dir-pyris-{port}-")
}

/// pyris: `_cleanup_owned_profile_dir`: remove the profile this daemon
/// created (never the persistent one).
pub fn cleanup_owned_profile_dir(state: &DaemonState) {
    let dir = state.session.lock().unwrap().owned_profile_dir.take();
    if let Some(d) = dir {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// Run every teardown hook (pyris: `_teardown_screencast`, plus whatever a
/// package flushes before the browser goes).
pub async fn run_teardown(state: &Arc<DaemonState>) {
    for h in state.ext::<Wiring>().teardown() {
        h(state.clone()).await;
    }
}

/// pyris: `_kill_session_bounded(timeout)`: wait at most `timeout` for the
/// dispatch lock and at most `timeout` for the engine's kill, then SIGKILL
/// the Chrome tree by its profile dir; the session is dropped regardless.
pub async fn kill_session_bounded(state: &Arc<DaemonState>, timeout: f64) {
    let Some(inst) = state.instance() else {
        return;
    };
    let limit = Duration::from_secs_f64(timeout);
    let held = tokio::time::timeout(limit, state.locks.act.lock()).await.ok();
    if held.is_none() {
        eprintln!(
            "/stop: an action held the dispatch lock for >{}s; killing the session anyway",
            py_float_str(timeout)
        );
    }
    let kill = async {
        // browser-use's `session.kill()` dispatches BrowserStopEvent first
        // (WP6 writes the HAR there).
        for h in state.ext::<Wiring>().on_stop() {
            h(state.clone()).await;
        }
        inst.shutdown().await?;
        state.browser.shutdown().await
    };
    let failure = match tokio::time::timeout(limit, kill).await {
        Ok(Ok(())) => None,
        Ok(Err(e)) => Some(if e.is_timeout() { "TimeoutError" } else { "BrowserError" }),
        Err(_) => Some("TimeoutError"),
    };
    if let Some(kind) = failure {
        let udd = state.session.lock().unwrap().user_data_dir.clone();
        let n = udd.as_deref().map(kill_chrome_using).unwrap_or(0);
        eprintln!(
            "session.kill() did not finish ({kind}); force-killed {n} Chrome process(es) on {}",
            udd.map(|p| p.display().to_string()).unwrap_or_else(|| "None".into())
        );
    }
    state.session.lock().unwrap().instance = None;
    drop(held);
}

/// pyris: `stop` (POST /stop): always succeeds once admitted.
pub async fn stop(state: Arc<DaemonState>, _req: Request) -> Response {
    let _session = state.locks.session.lock().await;
    run_teardown(&state).await;
    kill_session_bounded(&state, KILL_TIMEOUT_S).await;
    cleanup_owned_profile_dir(&state);
    {
        let mut o = state.owner.lock().unwrap();
        o.owner = None;
        o.co_drivers.clear();
        o.owner_since = None;
        o.owner_last_seen = None;
        o.owner_last_beat = None;
        o.owner_beats = 0;
    }
    let har = state.session.lock().unwrap().har.clone();
    Response::ok(json!({"ok": true, "har": har}))
}

/// SIGKILL every process (other than this one) with a command-line argument
/// containing `needle`. Only ever called with this daemon's own port-scoped
/// marker, so it reaps exactly the Chrome trees a previous instance of this
/// daemon launched.
#[cfg(target_os = "linux")]
fn kill_processes_with_arg(needle: &str) -> usize {
    let me = std::process::id() as i32;
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return 0;
    };
    let mut n = 0;
    for e in dir.flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        if pid == me {
            continue;
        }
        let Ok(cmd) = std::fs::read(e.path().join("cmdline")) else {
            continue;
        };
        let hit = cmd
            .split(|&b| b == 0)
            .any(|arg| String::from_utf8_lossy(arg).contains(needle));
        // SAFETY: plain signal send to a process carrying our own marker.
        if hit && unsafe { libc::kill(pid, libc::SIGKILL) } == 0 {
            n += 1;
        }
    }
    n
}

#[cfg(not(target_os = "linux"))]
fn kill_processes_with_arg(_needle: &str) -> usize {
    0
}

/// pyris: `_sweep_orphaned_profile_dirs` (startup only). On a port: remove
/// every `<tmp>/browser-use-user-data-dir-pyris-<PORT>-*`, SIGKILL the
/// processes carrying that marker and the Chrome left on the persistent
/// profile. In-process: the core's pid-scoped sweep (other live Meccha
/// processes and their browsers are never touched).
pub fn sweep_orphaned_profile_dirs(naming: &ProfileNaming, tmp: &Path, persistent: Option<&Path>) -> usize {
    match naming {
        ProfileNaming::Process => {
            sweep_orphan_profiles(tmp);
            0
        }
        ProfileNaming::Port(port) => {
            let marker = owned_profile_marker(*port);
            if let Ok(entries) = std::fs::read_dir(tmp) {
                for e in entries.flatten() {
                    if e.file_name().to_string_lossy().starts_with(&marker) {
                        let _ = std::fs::remove_dir_all(e.path());
                    }
                }
            }
            let mut killed = kill_processes_with_arg(&marker);
            if let Some(p) = persistent {
                killed += kill_chrome_using(p);
            }
            if killed > 0 {
                eprintln!(
                    "_sweep_orphaned_profile_dirs: killed {killed} orphaned Chrome process(es) from a previous instance"
                );
            }
            killed
        }
    }
}

/// The persistent profile (`PYRIS_PROFILE_DIR/browser-use-user-data-dir-persistent`)
/// when one is configured.
pub fn persistent_profile(state: &DaemonState) -> Option<PathBuf> {
    match &state.browser.config().profile {
        super::super::launch::ProfileMode::Persistent(p) => Some(p.clone()),
        super::super::launch::ProfileMode::Temporary => None,
    }
}

/// The startup sweep for this daemon's naming.
pub fn startup_sweep(state: &DaemonState) -> usize {
    let naming = state.ext::<ControlState>().naming.lock().unwrap().clone();
    let persistent = persistent_profile(state);
    debug_assert!(persistent.as_ref().is_none_or(|p| p.ends_with(PERSISTENT_SUBDIR)));
    sweep_orphaned_profile_dirs(&naming, &std::env::temp_dir(), persistent.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::launch::LaunchConfig;

    #[tokio::test]
    async fn stop_without_a_session_resets_the_owner() {
        let st = DaemonState::for_config(LaunchConfig::default());
        st.owner.lock().unwrap().owner = Some("a".into());
        st.owner.lock().unwrap().co_drivers.insert("b".into());
        st.session.lock().unwrap().har = Some("/tmp/x.har".into());
        let r = stop(st.clone(), Request::post("/stop", json!({}))).await;
        assert_eq!(r.json_value().unwrap(), &json!({"ok": true, "har": "/tmp/x.har"}));
        let o = st.owner.lock().unwrap().clone();
        assert!(o.owner.is_none() && o.co_drivers.is_empty());
    }

    #[test]
    fn port_sweep_removes_only_its_own_marker() {
        let tmp = tempfile::tempdir().unwrap();
        let mine = tmp.path().join(format!("{}abc12345", owned_profile_marker(54321)));
        let other_port = tmp.path().join(format!("{}abc12345", owned_profile_marker(54322)));
        let bare = tmp.path().join("browser-use-user-data-dir-xyz");
        for d in [&mine, &other_port, &bare] {
            std::fs::create_dir_all(d).unwrap();
        }
        sweep_orphaned_profile_dirs(&ProfileNaming::Port(54321), tmp.path(), None);
        assert!(!mine.exists());
        assert!(other_port.exists() && bare.exists());
    }
}
