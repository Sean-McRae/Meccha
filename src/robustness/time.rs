//! Clock jumps: the wall clock set back or forward (NTP corrections, a VM
//! or laptop resuming, WSL resyncing) must not stall timers for days or
//! escalate forever.

use crate::daemon::breaker::{Breaker, State};
use crate::daemon::supervisor::{decide, prune, Restart};
use crate::daemon::wake::{check, due, parse_condition, CheckEnv, Condition, Then, Wait};
use chrono::{Duration as ChronoDuration, Utc};
use serde_json::json;

#[test]
fn a_crash_recorded_before_the_clock_was_set_back_ages_out_normally() {
    let window = 3600;
    // Two crashes, then the clock is set back a year.
    let year = 365 * 86400;
    let mut crashes = vec![1_000_000_000, 1_000_000_100];
    let now = 1_000_000_100 - year;
    crashes.push(now);
    prune(&mut crashes, now, window);
    // All three count from "now" at the latest...
    assert_eq!(decide(&crashes, now, window), Restart::Escalate);
    // ...and an hour later they have aged out instead of counting for a year.
    let later = now + 3601;
    crashes.push(later);
    prune(&mut crashes, later, window);
    assert_eq!(decide(&crashes, later, window), Restart::Warm, "{crashes:?}");
}

#[test]
fn the_breaker_runs_on_a_clock_that_cannot_jump() {
    // The breaker's own arithmetic is pure; what matters is the clock it is
    // given. `mono_secs` never goes backwards, whatever the wall clock does.
    let a = crate::daemon::mono_secs();
    std::thread::sleep(std::time::Duration::from_millis(5));
    let b = crate::daemon::mono_secs();
    assert!(b >= a);
    let mut breaker = Breaker::new(1, 30);
    breaker.failure(a, "refused");
    assert_eq!(breaker.state, State::Open);
    assert!(breaker.take_probe(a + 30));
}

fn wait(condition: Condition) -> Wait {
    Wait { id: "w".into(), condition, reason: String::new(), then: Then::Park, registered_at: String::new(), last_checked: 0 }
}

#[test]
fn a_poll_is_not_postponed_when_the_clock_goes_back() {
    let mut w = wait(Condition::Command { command: "true".into(), until: Default::default(), every_secs: 60, baseline: None });
    let now = Utc::now().timestamp();
    w.last_checked = now;
    assert!(!due(&w, now + 30));
    assert!(due(&w, now + 60));
    // Set back by a day: polling resumes now, not in a day.
    assert!(due(&w, now - 86_400));
}

#[test]
fn a_relative_time_wait_fires_on_the_boot_clock_even_if_the_wall_clock_went_back() {
    let dir = tempfile::tempdir().unwrap();
    let now = Utc::now();
    let condition = parse_condition(&json!({"type": "time", "after_secs": 1}), dir.path(), dir.path(), "", now).unwrap();
    let Condition::Time { boot, .. } = &condition else { panic!("{condition:?}") };
    if boot.is_none() {
        eprintln!("no boot clock on this system; skipping");
        return;
    }
    let mut w = wait(condition);
    std::thread::sleep(std::time::Duration::from_millis(2100));
    // The wall clock now reads a day earlier than when the wait began.
    let set_back = now - ChronoDuration::days(1);
    let env = CheckEnv { session_dir: dir.path(), cwd: dir.path(), now: set_back };
    assert!(check(&mut w, &env).is_some(), "a 1 s wait must fire after 2 s of real time");
    // An absolute time is wall-clock by definition and is left as it was.
    let at = parse_condition(&json!({"type": "time", "at": (now + ChronoDuration::hours(1)).to_rfc3339()}), dir.path(), dir.path(), "", now).unwrap();
    let mut w = wait(at);
    assert!(check(&mut w, &CheckEnv { session_dir: dir.path(), cwd: dir.path(), now: set_back }).is_none());
}
