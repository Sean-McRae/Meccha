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
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    !stat.is_empty() && stat.rsplit(')').next().map(|r| !r.trim_start().starts_with('Z')).unwrap_or(false)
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
    let out = meccha(config, &["daemon", "start"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("Daemon started"));
    let state = config.join("daemon");
    let pidfile: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(state.join("daemon.pid")).unwrap()).unwrap();
    let watchdog = pidfile["pid"].as_i64().unwrap() as i32;
    // Its own session: closing the terminal does not reach it.
    let stat = std::fs::read_to_string(format!("/proc/{watchdog}/stat")).unwrap();
    let fields: Vec<&str> = stat.rsplit(')').next().unwrap().split_whitespace().collect();
    assert_eq!(fields[3].parse::<i32>().unwrap(), watchdog, "the watchdog leads its own session");
    let first = status(config).expect("daemon answers");
    let serve = first["pid"].as_i64().unwrap() as i32;
    assert_ne!(serve, watchdog);
    // Starting again finds it running.
    assert!(String::from_utf8_lossy(&meccha(config, &["daemon", "start"]).stdout).contains("already running"));

    // The daemon process dies: the watchdog brings it back.
    unsafe { libc::kill(serve, libc::SIGKILL) };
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
