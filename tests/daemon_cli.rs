//! The daemon as real processes: start detached, answer on its socket,
//! come back under the watchdog after its process dies, stop cleanly. Uses
//! a temporary config directory; signals only processes this test started
//! (recorded in that directory).

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn meccha(config: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_meccha"))
        .args(args)
        .env("MECCHA_CONFIG_DIR", config)
        .env("NO_COLOR", "1")
        .output()
        .expect("run meccha")
}

fn status(config: &Path) -> Option<serde_json::Value> {
    let out = meccha(config, &["daemon", "status", "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    value.get("ok").and_then(|v| v.as_bool()).filter(|ok| *ok).map(|_| value)
}

fn alive(pid: i32) -> bool {
    #[cfg(windows)]
    return meccha_sys::proc::alive(pid);
    #[cfg(not(windows))]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        !stat.is_empty() && stat.rsplit(')').next().map(|r| !r.trim_start().starts_with('Z')).unwrap_or(false)
    }
}

fn wait_for(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn the_daemon_starts_detached_survives_its_process_dying_and_stops() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path();
    std::fs::write(
        config.join("config.json"),
        r#"{"provider":{"protocol":"anthropic","base_url":"http://127.0.0.1:9","model":"test","auth":"none"}}"#,
    )
    .unwrap();
    let _reap = Reap(config.join("daemon"));
    let out = meccha(config, &["daemon", "start"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("Daemon started"));
    let state = config.join("daemon");
    let pidfile: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(state.join("daemon.pid")).unwrap()).unwrap();
    let watchdog = pidfile["pid"].as_i64().unwrap() as i32;
    // Its own session: closing the terminal does not reach it.
    #[cfg(not(windows))]
    {
        let stat = std::fs::read_to_string(format!("/proc/{watchdog}/stat")).unwrap();
        let fields: Vec<&str> = stat.rsplit(')').next().unwrap().split_whitespace().collect();
        assert_eq!(fields[3].parse::<i32>().unwrap(), watchdog, "the watchdog leads its own session");
    }
    let first = status(config).expect("daemon answers");
    let serve = first["pid"].as_i64().unwrap() as i32;
    assert_ne!(serve, watchdog);
    // Starting again finds it running.
    assert!(String::from_utf8_lossy(&meccha(config, &["daemon", "start"]).stdout).contains("already running"));

    // The daemon process dies: the watchdog brings it back.
    meccha_sys::proc::kill(serve);
    wait_for("a restarted daemon", 30, || status(config).map(|s| s["pid"].as_i64() != Some(serve as i64)).unwrap_or(false));
    let restarted = status(config).unwrap()["pid"].as_i64().unwrap() as i32;

    let out = meccha(config, &["daemon", "stop"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("Daemon stopped"), "{}", String::from_utf8_lossy(&out.stdout));
    wait_for("the processes to exit", 20, || !alive(watchdog) && !alive(restarted));
    assert!(status(config).is_none());
    assert!(!state.join("daemon.pid").exists());
    let out = meccha(config, &["daemon", "status"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("Daemon not running"));
}

fn write_config(config: &Path) {
    std::fs::write(
        config.join("config.json"),
        r#"{"provider":{"protocol":"anthropic","base_url":"http://127.0.0.1:9","model":"test","auth":"none"}}"#,
    )
    .unwrap();
}

/// Meccha processes working in this state directory (the watchdog and the
/// daemon run with it as their working directory).
#[cfg(not(windows))]
fn daemon_processes(state: &Path) -> Vec<i32> {
    let Ok(state) = std::fs::canonicalize(state) else { return Vec::new() };
    let exe = std::fs::canonicalize(env!("CARGO_BIN_EXE_meccha")).unwrap();
    std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok())
        .filter(|pid| alive(*pid))
        .filter(|pid| std::fs::read_link(format!("/proc/{pid}/cwd")).is_ok_and(|cwd| cwd == state))
        .filter(|pid| std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|e| e == exe))
        .collect()
}

/// The same on Windows, where no process sees another's working directory:
/// the ones that say it in their environment.
#[cfg(windows)]
fn daemon_processes(state: &Path) -> Vec<i32> {
    let config = state.parent().unwrap().display().to_string();
    let exe = meccha_sys::path::canonicalize(env!("CARGO_BIN_EXE_meccha")).unwrap();
    meccha_sys::proc::running(&exe).into_iter().filter(|pid| meccha_sys::proc::variable(*pid, "MECCHA_CONFIG_DIR").as_deref() == Some(&config)).collect()
}

/// Kills, by PID, the processes a test left in its state directory, even
/// when an assertion failed part way.
struct Reap(std::path::PathBuf);

impl Drop for Reap {
    fn drop(&mut self) {
        for pid in daemon_processes(&self.0) {
            meccha_sys::proc::kill(pid);
        }
    }
}

fn watchdog_pid(state: &Path) -> i32 {
    let pidfile: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(state.join("daemon.pid")).unwrap()).unwrap();
    pidfile["pid"].as_i64().unwrap() as i32
}

#[test]
fn concurrent_starts_all_succeed_and_leave_exactly_one_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path();
    write_config(config);
    let _reap = Reap(config.join("daemon"));
    let starts: Vec<_> = (0..4)
        .map(|_| {
            Command::new(env!("CARGO_BIN_EXE_meccha"))
                .args(["daemon", "start"])
                .env("MECCHA_CONFIG_DIR", config)
                .env("NO_COLOR", "1")
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for start in starts {
        let out = start.wait_with_output().unwrap();
        assert!(out.status.success(), "a racing start failed: {}", String::from_utf8_lossy(&out.stderr));
    }
    let state = config.join("daemon");
    // One watchdog and one daemon; the losing watchdogs exited.
    wait_for("the losers to exit", 10, || daemon_processes(&state).len() == 2);
    let watchdog = watchdog_pid(&state);
    let serve = status(config).expect("daemon answers")["pid"].as_i64().unwrap() as i32;
    let out = meccha(config, &["daemon", "stop"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("Daemon stopped"), "{}", String::from_utf8_lossy(&out.stdout));
    wait_for("the processes to exit", 20, || !alive(watchdog) && !alive(serve));
}

#[test]
fn a_second_daemon_waits_instead_of_stealing_the_socket() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path();
    write_config(config);
    let _reap = Reap(config.join("daemon"));
    assert!(meccha(config, &["daemon", "start"]).status.success());
    let first = status(config).expect("daemon answers")["pid"].as_i64().unwrap() as i32;
    let state = config.join("daemon");
    let watchdog = watchdog_pid(&state);
    // A second serving process for the same directory (run by hand, or one
    // left behind by a watchdog that was killed).
    let mut second = Command::new(env!("CARGO_BIN_EXE_meccha"))
        .args(["daemon", "serve"])
        .env("MECCHA_CONFIG_DIR", config)
        .current_dir(&state)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(2));
    assert!(second.try_wait().unwrap().is_none(), "the second daemon waits");
    assert_eq!(status(config).expect("the first still answers")["pid"].as_i64(), Some(first as i64));
    // When the first goes (its watchdog is stopped), the waiting one takes
    // over the socket.
    meccha_sys::proc::terminate(watchdog);
    wait_for("the first daemon and its watchdog to exit", 20, || !alive(first) && !alive(watchdog));
    wait_for("the second daemon to take over", 20, || status(config).is_some_and(|s| s["pid"].as_i64() == Some(second.id() as i64)));
    meccha_sys::proc::terminate(second.id() as i32);
    let _ = second.wait();
}

#[test]
fn stale_sockets_and_pid_files_neither_block_a_start_nor_get_a_stranger_killed() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path();
    write_config(config);
    let state = config.join("daemon");
    let _reap = Reap(state.clone());
    std::fs::create_dir_all(&state).unwrap();
    // A socket nobody listens on, left by a daemon that was killed.
    #[cfg(unix)]
    drop(std::os::unix::net::UnixListener::bind(state.join("daemon.sock")).unwrap());
    #[cfg(windows)]
    std::fs::write(state.join("daemon.sock"), r"\\.\pipe\meccha-nobody").unwrap();
    // A pid file naming a live process that is not the daemon (its PID was
    // reused): a process this test owns.
    let mut stranger = Command::new("sleep").arg("60").spawn().unwrap();
    std::fs::write(
        state.join("daemon.pid"),
        format!(r#"{{"pid":{},"start_time":1,"started_at":"2026-01-01T00:00:00Z"}}"#, stranger.id()),
    )
    .unwrap();
    assert!(String::from_utf8_lossy(&meccha(config, &["daemon", "status"]).stdout).contains("Daemon not running"));
    let _ = meccha(config, &["daemon", "stop"]);
    std::thread::sleep(Duration::from_millis(300));
    assert!(stranger.try_wait().unwrap().is_none(), "stop signalled a process that is not the daemon");
    let out = meccha(config, &["daemon", "start"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let serve = status(config).expect("daemon answers")["pid"].as_i64().unwrap() as i32;
    let watchdog = watchdog_pid(&state);
    assert!(meccha(config, &["daemon", "stop"]).status.success());
    wait_for("the processes to exit", 20, || !alive(watchdog) && !alive(serve));
    let _ = stranger.kill();
    let _ = stranger.wait();
}

#[test]
fn a_stop_while_the_watchdog_is_restarting_the_daemon_stops_it() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path();
    write_config(config);
    let state = config.join("daemon");
    let _reap = Reap(state.clone());
    assert!(meccha(config, &["daemon", "start"]).status.success());
    let watchdog = watchdog_pid(&state);
    let serve = status(config).expect("daemon answers")["pid"].as_i64().unwrap() as i32;
    // The daemon dies; the stop arrives while the watchdog waits to restart it.
    meccha_sys::proc::kill(serve);
    wait_for("the daemon to die", 10, || !alive(serve));
    let out = meccha(config, &["daemon", "stop"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("Daemon stopped"), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    wait_for("the processes to exit", 20, || daemon_processes(&state).is_empty());
    assert!(!alive(watchdog));
    assert!(status(config).is_none());
}
