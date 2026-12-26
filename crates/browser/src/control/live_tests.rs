//! The control plane against real headless Chromium . Stand-in actions and GET
//! /state come from [`super::testkit`] until the other packages land. Every test skips
//! with a printed reason when no Chrome is found; nothing here talks to
//! anything but 127.0.0.1.

use super::testkit::{act, chrome, config, daemon, fixture_server, get, post, processes_with};
use super::{stop, Daemon, ProfileNaming, Wiring};
use crate::dispatch::{Request, ROUTES};
use crate::launch::{ProfileMode, PERSISTENT_SUBDIR};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const OTHER: &str = "some-other-real-driver";

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

async fn state_url(d: &Daemon) -> String {
    let (_, st) = get(d, "/state", None, &[]).await;
    s(&st["url"]).to_string()
}

async fn raw_post(d: &Daemon, path: &str, body: &[u8]) -> (u16, Value) {
    let mut r = Request::new("POST", path);
    r.body = Some(body.to_vec());
    super::testkit::call(d, r).await
}

/// A port number for the port-scoped profile marker (nothing binds it).
fn naming_port() -> u16 {
    40_000 + (std::process::id() as u16 % 10_000) + rand::random_range(0..10_000u16)
}

fn marked_dirs(marker: &str) -> Vec<PathBuf> {
    std::fs::read_dir(std::env::temp_dir())
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with(marker))
                .map(|e| e.path())
                .collect()
        })
        .unwrap_or_default()
}

async fn wait_until(mut f: impl FnMut() -> bool, secs: u64) -> bool {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if f() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    f()
}

// test_owner_lock_dashboard_exemption, test_owner_lock_heartbeat (the
// daemon half), test_owner_lock_liveness
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn owner_lock_codriver_dashboard_heartbeat_liveness_and_identity() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let d = daemon(config(&chrome, data.path()), ProfileNaming::Process);

    // test_start_warns_anonymous_and_names_a_client (first half)
    let (st, r) = post(&d, "/start", None, json!({})).await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["client_id"], "anonymous");
    assert!(s(&r["warning"]).contains("X-Meccha-Client"), "{r}");

    // test_declared_codriver_may_drive_but_not_end_the_session
    let co = "test-codriver-admitted";
    let undeclared = "test-client-never-admitted";
    assert_eq!(get(&d, "/state", Some(undeclared), &[]).await.0, 423);
    let (st, b) = post(&d, "/handoff", None, json!({"to": co, "co": true})).await;
    assert_eq!(st, 200, "{b}");
    assert_eq!((b["ok"].clone(), b["transferred"].clone(), b["owner"].clone()), (json!(true), json!(false), json!("anonymous")));
    assert!(b["co_drivers"].as_array().unwrap().contains(&json!(co)), "{b}");
    assert_eq!(get(&d, "/state", Some(co), &[]).await.0, 200);
    let (st, b) = act(&d, Some(co), "viewport_size", json!({})).await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(post(&d, "/stop", Some(co), json!({})).await.0, 423);
    assert_eq!(post(&d, "/handoff", Some(co), json!({"to": undeclared, "co": true})).await.0, 423);
    let (st, b) = post(&d, "/handoff", None, json!({"to": co, "co": true, "remove": true})).await;
    assert_eq!(st, 200);
    assert!(!b["co_drivers"].as_array().unwrap().contains(&json!(co)), "{b}");

    // test_dashboard_viewer_client_id_bypasses_the_owner_lock / _does_not_bypass_on_a_mutating_method
    assert_eq!(get(&d, "/state", Some(OTHER), &[]).await.0, 423);
    assert_eq!(get(&d, "/state", Some("meccha-dashboard"), &[]).await.0, 200);
    assert_eq!(post(&d, "/start", Some("meccha-dashboard"), json!({})).await.0, 423);

    // test_owner_heartbeat_is_recorded
    assert_eq!(get(&d, "/state", Some("anonymous"), &[]).await.0, 200);
    let (st, before) = get(&d, "/state", Some(OTHER), &[]).await;
    assert_eq!(st, 423);
    let beats_before = before["owner_beats"].as_u64().unwrap();
    let (st, b) = post(&d, "/heartbeat", Some("anonymous"), json!({})).await;
    assert_eq!(st, 200, "{b}");
    assert_eq!((b["ok"].clone(), b["recorded"].clone()), (json!(true), json!(true)));
    assert_eq!(b["owner_beats"].as_u64().unwrap(), beats_before + 1);
    assert!(b["interval_s"].as_f64().unwrap() > 0.0);
    // test_heartbeat_from_an_undeclared_client_is_refused_not_silently_ignored
    let (st, b) = post(&d, "/heartbeat", Some(OTHER), json!({})).await;
    assert_eq!((st, s(&b["error"])), (423, "locked"));
    // test_423_carries_the_callers_own_client_id / test_423_explains_what_your_client_id_is_for
    let (_, b) = get(&d, "/state", Some(OTHER), &[]).await;
    assert_eq!(b["your_client_id"], OTHER);
    assert_eq!(b["owner"], "anonymous");
    let msg = s(&b["message"]);
    assert!(msg.contains("your_client_id") && msg.contains("co-driver"), "{msg}");

    // test_locked_response_reports_owner_liveness
    assert!(b["owner_held_for_s"].as_f64().unwrap() >= 0.0 && b["owner_idle_for_s"].as_f64().unwrap() >= 0.0, "{b}");
    assert!(msg.contains("held the browser for"), "{msg}");
    let verdict = s(&b["owner_liveness"]);
    assert!(["alive", "unresponsive", "unknown"].contains(&verdict), "{b}");
    let seize = regex::Regex::new(r#"(?i)force['"]?\s*:\s*true"#).unwrap();
    if verdict == "alive" {
        assert!(!seize.is_match(msg), "{msg}");
    }
    // test_owner_activity_refreshes_its_own_liveness
    assert_eq!(get(&d, "/state", Some("anonymous"), &[]).await.0, 200);
    get(&d, "/state", Some("totally-unrelated-client"), &[]).await;
    assert_eq!(get(&d, "/state", Some("anonymous"), &[]).await.0, 200);
    let (st, refused) = get(&d, "/state", Some(OTHER), &[]).await;
    assert_eq!(st, 423);
    assert!(refused["owner_idle_for_s"].as_f64().unwrap() < 30.0, "{refused}");

    // test_start_warns_anonymous_and_names_a_client (second half)
    assert_eq!(post(&d, "/stop", None, json!({})).await.0, 200);
    let me = Some("test-actor-1");
    let (st, r) = post(&d, "/start", me, json!({})).await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["client_id"], "test-actor-1");
    assert!(r.get("warning").is_none(), "{r}");
    assert_eq!(act(&d, Some("test-actor-2"), "navigate", json!({"url": "about:blank"})).await.0, 423);
    let (st, b) = act(&d, me, "navigate", json!({"url": "about:blank"})).await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(post(&d, "/stop", me, json!({})).await.0, 200);
}

// test_contract_sync (the router half)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_contract_and_idempotent_restart() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let fx = fixture_server().await;
    let d = daemon(config(&chrome, data.path()), ProfileNaming::Process);

    let (st, first) = post(&d, "/start", None, json!({})).await;
    assert_eq!(st, 200, "{first}");
    assert!(first.get("already_running").is_none());
    let keys: Vec<&str> = first.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        ["ok", "har", "proxy", "actions", "action_docs", "endpoints", "keys", "client_id", "warning"]
    );
    assert_eq!(first["har"], json!(d.state.paths.default_har.to_string_lossy()));
    assert_eq!(first["proxy"], false);
    // browser-use's built-ins (the actions package, `extract` excluded) with the input package's
    // 24 actions over them (the input package, the capture package's screenshot among them).
    let actions: Vec<&str> = first["actions"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    let mut sorted = actions.clone();
    sorted.sort_unstable();
    assert_eq!(actions, sorted, "actions are sorted");
    for a in crate::input::BROWSER_ACTION_NAMES.iter().chain(&["navigate", "click", "input", "wait", "done"]) {
        assert!(actions.contains(a), "{a} missing from {actions:?}");
    }
    assert!(!actions.contains(&"extract"));
    let docs: Vec<String> = first["action_docs"].as_object().unwrap().keys().cloned().collect();
    assert_eq!(docs, d.state.ext::<Wiring>().build_registry().names(), "registration order");
    assert_eq!(first["action_docs"]["navigate"]["params"], json!(["url", "new_tab"]));
    let endpoints: Vec<String> = ROUTES
        .iter()
        .filter(|r| r.method == "GET" || r.method == "POST")
        .map(|r| format!("{} {}", r.method, r.path))
        .collect();
    let got: Vec<String> = first["endpoints"].as_object().unwrap().keys().cloned().collect();
    assert_eq!(got, endpoints);
    assert!(first["endpoints"].as_object().unwrap().values().all(|v| !s(v).is_empty()));
    assert!(first["keys"].as_array().is_some_and(|k| k.contains(&json!("enter"))));

    // test_repeat_start_keeps_the_live_page
    let (st, b) = act(&d, None, "navigate", json!({"url": format!("{fx}/normal.html")})).await;
    assert_eq!(st, 200, "{b}");
    assert!(state_url(&d).await.ends_with("/normal.html"));
    let (_, again) = post(&d, "/start", None, json!({})).await;
    assert_eq!(again["already_running"], true, "{again}");
    assert!(s(&again["url"]).ends_with("/normal.html"), "{again}");
    assert_eq!(again["actions"], first["actions"]);
    assert_eq!(again["action_docs"], first["action_docs"]);
    assert!(s(&again["note"]).contains("force:true"));
    assert!(state_url(&d).await.ends_with("/normal.html"));
    let (st, forced) = post(&d, "/start", None, json!({"force": true})).await;
    assert_eq!(st, 200, "{forced}");
    assert!(forced.get("already_running").is_none());
    assert!(!state_url(&d).await.ends_with("/normal.html"));
    // An explicit proxy key is a new launch request, never the no-op.
    let (st, p) = post(&d, "/start", None, json!({"proxy": {"bypass": "localhost"}})).await;
    assert_eq!(st, 200, "{p}");
    assert!(p.get("already_running").is_none());
    assert_eq!(p["proxy"], true);
    assert_eq!(post(&d, "/stop", None, json!({})).await.0, 200);
}

#[test]
fn browse_md_names_every_endpoint_and_nothing_else() {
    let re = regex::Regex::new(r"\b(GET|POST) (/\w+)").unwrap();
    let named: std::collections::BTreeSet<String> =
        re.captures_iter(super::docs::BROWSE_CONTRACT).map(|c| format!("{} {}", &c[1], &c[2])).collect();
    let routes: std::collections::BTreeSet<String> = ROUTES.iter().map(|r| format!("{} {}", r.method, r.path)).collect();
    assert_eq!(named, routes);
    for p in ["clip", "clip_index", "scale", "frame_id", "target_id"] {
        assert!(super::docs::BROWSE_CONTRACT.contains(p), "{p}");
    }
    assert!(!regex::Regex::new(r"\bextract\b").unwrap().is_match(super::docs::BROWSE_CONTRACT));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_bodies_memory_history_and_latency() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let fx = fixture_server().await;
    let d = daemon(config(&chrome, data.path()), ProfileNaming::Process);
    assert_eq!(post(&d, "/start", None, json!({})).await.0, 200);
    let widget = json!({"url": format!("{fx}/widget.html")});
    assert_eq!(act(&d, None, "navigate", widget.clone()).await.0, 200);

    // test_malformed_json_bodies_are_json_400s (the /act and /start half)
    for path in ["/act", "/start"] {
        let (st, b) = raw_post(&d, path, br#"{"action":"mouse_click","params":{"x":473 490}}"#).await;
        assert_eq!(st, 400, "{path} {b}");
        assert_eq!(b["ok"], false);
        assert!(s(&b["error"]).contains("JSON"), "{b}");
    }
    let (st, b) = raw_post(&d, "/act", b"[1,2]").await;
    assert_eq!((st, b["ok"].clone()), (400, json!(false)));

    // test_memory_set_get_append_delete_and_state_keys
    post(&d, "/memory", None, json!({"key": "goal", "value": {"task": "reach 128"}})).await;
    let (_, r) = get(&d, "/memory", None, &[("key", "goal")]).await;
    assert_eq!((r["present"].clone(), r["value"].clone()), (json!(true), json!({"task": "reach 128"})));
    post(&d, "/memory", None, json!({"key": "tried", "append": "left-first"})).await;
    post(&d, "/memory", None, json!({"key": "tried", "append": "down-first"})).await;
    assert_eq!(get(&d, "/memory", None, &[("key", "tried")]).await.1["value"], json!(["left-first", "down-first"]));
    let (_, st) = get(&d, "/state", None, &[]).await;
    let mk = st["memory_keys"].as_array().unwrap();
    assert!(mk.contains(&json!("goal")) && mk.contains(&json!("tried")), "{st}");
    let (_, r) = post(&d, "/memory", None, json!({"key": "tried", "delete": true})).await;
    assert!(!r["keys"].as_array().unwrap().contains(&json!("tried")));
    assert_eq!(post(&d, "/memory", None, json!({"key": ""})).await.0, 400);

    // test_history_records_actions_and_flags_a_repeating_cycle
    for _ in 0..4 {
        act(&d, None, "key_press", json!({"key": "a"})).await;
        act(&d, None, "key_press", json!({"key": "b"})).await;
    }
    let (_, h) = get(&d, "/history", None, &[("n", "8")]).await;
    assert_eq!((h["ok"].clone(), h["count"].clone()), (json!(true), json!(8)), "{h}");
    let recs = h["records"].as_array().unwrap();
    assert!(recs.iter().all(|r| r["action"] == "key_press" && r["ok"] == true && r["via"] == "act" && !s(&r["url"]).is_empty()), "{h}");
    assert_eq!(h["loop"]["repeating_cycle"], 2, "{h}");
    for _ in 0..3 {
        act(&d, None, "key_press", json!({"key": "c"})).await;
    }
    let (_, h) = get(&d, "/history", None, &[("n", "3")]).await;
    assert_eq!(h["loop"]["longest_identical_run"], 3, "{h}");

    // test_act_logs_endpoint_action_and_timing_fields / test_state_read_logged_with_no_action
    let log = d.state.paths.latency_log.clone();
    let last = |p: &Path| -> Value {
        let text = std::fs::read_to_string(p).unwrap_or_default();
        serde_json::from_str(text.lines().last().unwrap_or("null")).unwrap()
    };
    assert_eq!(act(&d, None, "key_press", json!({"key": "a"})).await.0, 200);
    let rec = last(&log);
    assert_eq!((rec["endpoint"].clone(), rec["action"].clone()), (json!("/act"), json!("key_press")), "{rec}");
    assert!(rec["ts"].as_f64().unwrap() > 0.0);
    let f = |k: &str| rec[k].as_f64().unwrap();
    assert!(f("total_ms") >= 0.0 && f("stealth_ms") >= 0.0 && f("infra_ms") >= 0.0);
    assert!((f("infra_ms") - (f("total_ms") - f("stealth_ms")).max(0.0)).abs() < 2e-3, "{rec}");
    get(&d, "/state", None, &[]).await;
    let rec = last(&log);
    assert_eq!((rec["endpoint"].clone(), rec["action"].clone()), (json!("/state"), Value::Null), "{rec}");
    // The stealth/infra split (test_mouse_hold_reports_stealth_delay_...):
    // whatever the stealth scope reports is stealth_ms, not infra.
    d.state.ext::<Wiring>().set_stealth_scope(Arc::new(|fut| {
        Box::pin(async move {
            fut.await;
            1.0
        })
    }));
    assert_eq!(act(&d, None, "key_press", json!({"key": "a"})).await.0, 200);
    let rec = last(&log);
    assert!(rec["stealth_ms"].as_f64().unwrap() >= 900.0 && rec["infra_ms"].as_f64().unwrap() < rec["stealth_ms"].as_f64().unwrap(), "{rec}");

    // test_memory_survives_stop_and_start
    post(&d, "/memory", None, json!({"key": "plan", "value": [1, 2, 3]})).await;
    assert_eq!(post(&d, "/stop", None, json!({})).await.0, 200);
    assert_eq!(post(&d, "/start", None, json!({})).await.0, 200);
    assert_eq!(get(&d, "/memory", None, &[("key", "plan")]).await.1["value"], json!([1, 2, 3]));
    post(&d, "/memory", None, json!({"key": "plan", "delete": true})).await;
    assert_eq!(post(&d, "/stop", None, json!({})).await.0, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn owned_profile_dirs_are_removed_on_stop_and_replace() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let port = naming_port();
    let marker = stop::owned_profile_marker(port);
    let d = daemon(config(&chrome, data.path()), ProfileNaming::Port(port));

    // test_stop_removes_the_profile_dir_it_created
    assert_eq!(post(&d, "/start", None, json!({})).await.0, 200);
    assert_eq!(marked_dirs(&marker).len(), 1, "{:?}", marked_dirs(&marker));
    assert_eq!(post(&d, "/stop", None, json!({})).await.0, 200);
    assert!(marked_dirs(&marker).is_empty(), "{:?}", marked_dirs(&marker));

    // test_start_replacing_an_active_session_removes_the_prior_profile_dir
    assert_eq!(post(&d, "/start", None, json!({})).await.0, 200);
    let first = marked_dirs(&marker);
    assert_eq!(first.len(), 1);
    assert_eq!(post(&d, "/start", None, json!({"force": true})).await.0, 200);
    let now = marked_dirs(&marker);
    assert!(!now.contains(&first[0]), "the old profile survived a replacing /start");
    assert_eq!(now.len(), 1);
    assert_eq!(post(&d, "/stop", None, json!({})).await.0, 200);
    assert!(marked_dirs(&marker).is_empty());

    // In-process naming: the core's per-process profile goes too.
    let d2 = daemon(config(&chrome, data.path()), ProfileNaming::Process);
    assert_eq!(post(&d2, "/start", None, json!({})).await.0, 200);
    let udd = d2.state.session.lock().unwrap().user_data_dir.clone().unwrap();
    assert!(udd.is_dir() && udd.to_string_lossy().contains("browser-use-user-data-dir-meccha-"), "{udd:?}");
    assert_eq!(post(&d2, "/stop", None, json!({})).await.0, 200);
    assert!(!udd.exists(), "{udd:?} survived /stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persistent_profile_survives_stop_start_and_boot_sweep_kills_its_orphans() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let persistent = root.path().join(PERSISTENT_SUBDIR);
    let fx = fixture_server().await;
    let port = naming_port();
    let mut cfg = config(&chrome, data.path());
    cfg.profile = ProfileMode::Persistent(persistent.clone());
    let d = daemon(cfg, ProfileNaming::Port(port));

    // test_profile_dir_survives_stop_start
    assert_eq!(post(&d, "/start", None, json!({})).await.0, 200);
    assert_eq!(act(&d, None, "navigate", json!({"url": format!("{fx}/normal.html")})).await.0, 200);
    let page = d.state.instance().unwrap().focused_page().await.unwrap();
    page.evaluate("localStorage.setItem('meccha_persist', 'yes'); 'ok'").await.unwrap();
    assert_eq!(post(&d, "/stop", None, json!({})).await.0, 200);
    assert!(std::fs::read_dir(root.path()).unwrap().next().is_some(), "profile root empty after /stop");
    assert!(persistent.is_dir(), "the persistent profile must never be removed");
    assert_eq!(post(&d, "/start", None, json!({})).await.0, 200);
    assert_eq!(act(&d, None, "navigate", json!({"url": format!("{fx}/normal.html")})).await.0, 200);
    let page = d.state.instance().unwrap().focused_page().await.unwrap();
    assert_eq!(page.evaluate("localStorage.getItem('meccha_persist')").await.unwrap(), json!("yes"));
    assert_eq!(post(&d, "/stop", None, json!({})).await.0, 200);

    // Elsewhere a Chrome is not looked for by its profile; on Windows none
    // outlives the Meccha that started it.
    if cfg!(not(target_os = "linux")) {
        return;
    }
    // test_boot_sweep_kills_chrome_left_on_the_persistent_profile: the debris
    // a killed daemon leaves is a Chrome still running on the profile.
    let needle = format!("--user-data-dir={}", persistent.display());
    let mut orphan = std::process::Command::new(&chrome)
        .args(["--headless=new", "--no-first-run", "--no-default-browser-check", "--disable-gpu"])
        .arg(&needle)
        .arg("about:blank")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    assert!(wait_until(|| !processes_with(&needle).is_empty(), 20).await, "the orphan never started");
    let killed = stop::sweep_orphaned_profile_dirs(&ProfileNaming::Port(port), &std::env::temp_dir(), Some(&persistent));
    assert!(killed >= 1, "nothing killed");
    let _ = orphan.wait();
    assert!(wait_until(|| processes_with(&needle).is_empty(), 10).await, "orphaned Chrome survived the boot sweep");
    // The next daemon on that profile starts cleanly.
    let (st, b) = post(&d, "/start", None, json!({})).await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(post(&d, "/stop", None, json!({})).await.0, 200);
    assert!(processes_with(&needle).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resilience_bounds_tab_loss_and_dead_browser() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let fx = fixture_server().await;
    let d = daemon(config(&chrome, data.path()), ProfileNaming::Process);
    assert_eq!(post(&d, "/start", None, json!({})).await.0, 200);
    let widget = json!({"url": format!("{fx}/widget.html")});
    assert_eq!(act(&d, None, "navigate", widget.clone()).await.0, 200);

    // test_action_timeout_bounds_hung_action
    let (st, b) = post(&d, "/act", None, json!({"action": "wait", "params": {"seconds": 5}, "timeout": 1})).await;
    assert_eq!(st, 504, "{b}");
    assert!(s(&b["error"]).contains("timed out"), "{b}");
    assert_eq!(act(&d, None, "key_press", json!({"key": "a"})).await.0, 200);

    // test_read_endpoint_is_bounded
    let (st, b) = get(&d, "/state", None, &[("timeout", "0.001")]).await;
    assert_eq!(st, 504, "{b}");
    assert_eq!(b["error"], "timeout");
    assert!(s(&b["message"]).contains("stop_loading"), "{b}");
    assert!(!state_url(&d).await.is_empty());

    // test_tab_lost_surfaced_when_page_vanishes
    let (st, b) = act(&d, None, "key_press", json!({"key": "a"})).await;
    assert_eq!(st, 200);
    assert!(b.get("tab_lost").is_none(), "{b}");
    let page = d.state.instance().unwrap().focused_page().await.unwrap();
    page.evaluate("setTimeout(() => { window.location = 'about:blank'; }, 0); 1").await.unwrap();
    let mut href = String::new();
    for _ in 0..50 {
        href = page.evaluate("location.href").await.ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
        if href == "about:blank" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(href, "about:blank");
    let (st, b) = act(&d, None, "key_press", json!({"key": "a"})).await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(b["tab_lost"], true, "{b}");
    assert!(s(&b["note"]).contains("widget.html"), "{b}");
    assert_eq!(act(&d, None, "navigate", widget.clone()).await.0, 200);
    let (_, b) = act(&d, None, "key_press", json!({"key": "a"})).await;
    assert!(b.get("tab_lost").is_none(), "{b}");

    // test_intentional_blank_navigation_is_not_tab_loss
    assert_eq!(act(&d, None, "navigate", json!({"url": "about:blank"})).await.0, 200);
    let (st, b) = act(&d, None, "key_press", json!({"key": "a"})).await;
    assert_eq!(st, 200);
    assert!(b.get("tab_lost").is_none(), "{b}");

    // test_dead_browser_is_reported_with_recovery
    assert_eq!(act(&d, None, "navigate", widget.clone()).await.1["ok"], true);
    assert_eq!(get(&d, "/state", None, &[]).await.1["browser_dead"], false);
    let pid = d.state.instance().unwrap().pid();
    // Our own Chrome, by pid.
    meccha_sys::proc::kill(pid as i32);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let (_, b) = act(&d, None, "key_press", json!({"key": "a"})).await;
    assert_eq!((b["ok"].clone(), b["browser_dead"].clone()), (json!(false), json!(true)), "{b}");
    let hint = s(&b["hint"]);
    assert!(hint.contains("POST /stop") && hint.contains("POST /start"), "{b}");
    assert_eq!(get(&d, "/state", None, &[]).await.1["browser_dead"], true);
    assert_eq!(post(&d, "/stop", None, json!({})).await.0, 200);
    assert_eq!(post(&d, "/start", None, json!({})).await.0, 200);
    assert_eq!(act(&d, None, "navigate", widget).await.1["ok"], true);
    assert_eq!(get(&d, "/state", None, &[]).await.1["browser_dead"], false);
    assert_eq!(post(&d, "/stop", None, json!({})).await.0, 200);
}

/// One HTTP/1.1 exchange on `sock`: the status and the body.
async fn exchange(sock: &mut tokio::net::TcpStream, raw: &str) -> (u16, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    sock.write_all(raw.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..p]).to_string();
            let len: usize = head
                .lines()
                .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap()))
                .unwrap_or(0);
            if buf.len() >= p + 4 + len {
                let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
                let body = String::from_utf8_lossy(&buf[p + 4..p + 4 + len]).to_string();
                return (status, body);
            }
        }
        let n = sock.read(&mut chunk).await.unwrap();
        assert!(n > 0, "connection closed early: {}", String::from_utf8_lossy(&buf));
        buf.extend_from_slice(&chunk[..n]);
    }
}

// The loopback listener: the contract's wire format (headers, keep-alive,
// chunked bodies, 404/405) over the same daemon.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loopback_listener_speaks_meccha_http() {
    let data = tempfile::tempdir().unwrap();
    let cfg = crate::LaunchConfig { data_dir: data.path().to_path_buf(), ..Default::default() };
    let d = daemon(cfg, ProfileNaming::Port(naming_port()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(super::http::serve(d.clone(), listener));
    let mut sock = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();

    let body = r#"{"key": "goal", "value": "café"}"#;
    let (st, b) = exchange(
        &mut sock,
        &format!("POST /memory HTTP/1.1\r\nHost: x\r\nX-Meccha-Client: a\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()),
    )
    .await;
    assert_eq!(st, 200, "{b}");
    // Python's json.dumps: ensure_ascii, ", " separators.
    assert!(b.contains(r#""value": "caf\u00e9""#), "{b}");
    // Keep-alive: the same socket answers again; queries are decoded.
    let (st, b) = exchange(&mut sock, "GET /memory?key=go%61l HTTP/1.1\r\nHost: x\r\n\r\n").await;
    assert_eq!(st, 200);
    assert!(b.contains(r#""present": true"#), "{b}");
    let chunked = "POST /memory HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\nf\r\n{\"key\": \"n\", \"v\r\n9\r\nalue\": 1}\r\n0\r\n\r\n";
    let (st, b) = exchange(&mut sock, chunked).await;
    assert_eq!(st, 200, "{b}");
    assert!(b.contains(r#""keys": ["goal", "n"]"#), "{b}");
    let (st, b) = exchange(&mut sock, "GET /history?n=5 HTTP/1.1\r\nHost: x\r\n\r\n").await;
    assert_eq!(st, 200, "{b}");
    assert!(b.starts_with(r#"{"ok": true, "count": 0"#), "{b}");
    let (st, _) = exchange(&mut sock, "GET /nope HTTP/1.1\r\nHost: x\r\n\r\n").await;
    assert_eq!(st, 404);
    let (st, b) = exchange(&mut sock, "POST /act HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\n\r\n[1,2]").await;
    assert_eq!(st, 400, "{b}");
    // No session: /act and the net package's /tabs refuse with the contract's text.
    let (st, b) = exchange(&mut sock, "POST /act HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\n\r\n{}").await;
    assert_eq!((st, b.as_str()), (400, r#"{"error": "no session; POST /start first"}"#));
    let (st, b) = exchange(&mut sock, "GET /tabs HTTP/1.1\r\nHost: x\r\n\r\n").await;
    assert_eq!((st, b.as_str()), (400, r#"{"error": "no session"}"#));
}

// The film of the page goes along to the tab the agent goes to, and ends
// with the last who needs it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_film_follows_the_focused_tab() {
    use crate::stream::{frames::decode_frame, screencast::ConsumerGuard, stream_state};
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let fx = fixture_server().await;
    let d = daemon(config(&chrome, data.path()), ProfileNaming::Process);
    assert_eq!(post(&d, "/start", None, json!({})).await.0, 200);
    let film = stream_state(&d.state);
    // The film shows a page of this colour (0 red, 1 green, 2 blue).
    let shows = |main: usize| {
        let film = film.clone();
        async move {
            let end = Instant::now() + Duration::from_secs(30);
            loop {
                let last = film.frames.frame();
                let px = last.as_ref().map(|f| decode_frame(&f.data).unwrap().get_pixel(5, 5).0);
                if px.is_some_and(|p| (0..3).all(|c| c == main || p[main] > p[c])) {
                    return;
                }
                assert!(Instant::now() < end, "{px:?} instead of {main}");
                film.frames.wait_frame_after(last.map_or(0, |f| f.id), Duration::from_millis(300)).await;
            }
        }
    };
    let go = |url: String, new_tab: bool| {
        let d = d.clone();
        async move {
            let (st, b) = act(&d, None, "navigate", json!({"url": url, "new_tab": new_tab})).await;
            assert_eq!(st, 200, "{b}");
        }
    };
    go("data:text/html,<body style='background:red'></body>".into(), false).await;
    let first = d.state.instance().unwrap().focused_target().unwrap();
    go("data:text/html,<body style='background:blue'></body>".into(), true).await;
    let guard = ConsumerGuard::new(&d.state).await;
    guard.acquire().await.unwrap();
    shows(2).await;
    let (st, b) = act(&d, None, "switch", json!({"tab_id": &first[first.len() - 4..]})).await;
    assert_eq!(st, 200, "{b}");
    shows(0).await;
    go(format!("{fx}/screencast_tab3_green.html"), true).await;
    shows(1).await;
    assert!(film.cast.target().is_some() && film.cast.client_count() == 1);
    guard.release().await;
    assert!(film.cast.target().is_none() && film.cast.client_count() == 0);
    assert_eq!(post(&d, "/stop", None, json!({})).await.0, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_can_draw_in_3d() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let fx = fixture_server().await;
    let d = daemon(config(&chrome, data.path()), ProfileNaming::Process);
    assert_eq!(post(&d, "/start", None, json!({})).await.0, 200);
    assert_eq!(act(&d, None, "navigate", json!({"url": format!("{fx}/white.html")})).await.0, 200);
    let page = d.state.instance().unwrap().focused_page().await.unwrap();
    let got = page
        .evaluate(
            "(() => { const g = document.createElement('canvas').getContext('webgl2'); if (!g) return 'no 3D'; \
             g.clearColor(1, 0, 0, 1); g.clear(g.COLOR_BUFFER_BIT); const p = new Uint8Array(4); \
             g.readPixels(0, 0, 1, 1, g.RGBA, g.UNSIGNED_BYTE, p); return [...p].join() })()",
        )
        .await
        .unwrap();
    assert_eq!(got, json!("255,0,0,255"));
    assert_eq!(post(&d, "/stop", None, json!({})).await.0, 200);
}

/// Without a window Chrome needs no display, yet its 3D looks for the one that
/// is named: an SSH session or a container can name one where nobody answers.
#[cfg(target_os = "linux")]
#[test]
fn a_display_that_is_gone_does_not_take_3d_with_it() {
    // The second as with a graphics card, but drawn by the processor all the
    // same: a test touches no card.
    for graphics in ["software", "card"] {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "control::live_tests::a_page_can_draw_in_3d"])
            .env_remove("WAYLAND_DISPLAY")
            .env("DISPLAY", ":77")
            .env("MECCHA_BROWSER_GRAPHICS", graphics)
            .env("MECCHA_TEST_CHROME_ARG", "--use-angle=swiftshader")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && said.contains("1 passed"), "{graphics}: {said}{}", String::from_utf8_lossy(&out.stderr));
    }
}

/// A display can be named and gone: X and Wayland alike. No window can be had
/// there, but a browser can.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn where_no_window_can_be_had_the_browser_comes_without_one() {
    if std::env::var_os("MECCHA_TEST_GONE").is_none() {
        for (name, gone) in [("DISPLAY", ":77"), ("WAYLAND_DISPLAY", "wayland-gone")] {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "control::live_tests::where_no_window_can_be_had_the_browser_comes_without_one"])
                .env_remove("DISPLAY")
                .env_remove("WAYLAND_DISPLAY")
                .env(name, gone)
                .env("MECCHA_TEST_GONE", "1")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && said.contains("1 passed"), "{name}: {said}{}", String::from_utf8_lossy(&out.stderr));
        }
        return;
    }
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let fx = fixture_server().await;
    let d = daemon(config(&chrome, data.path()), ProfileNaming::Process);
    let (st, b) = post(&d, "/start", None, json!({})).await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(act(&d, None, "navigate", json!({"url": format!("{fx}/white.html")})).await.0, 200);
    let inst = d.state.instance().unwrap();
    let why = inst.take_no_window().unwrap_or_default();
    assert!(inst.headless() && (why == "Missing X server or $DISPLAY" || why.starts_with("Failed to connect to Wayland display")), "{why}");
    assert_eq!(inst.take_no_window(), None, "told once");
    assert_eq!(post(&d, "/stop", None, json!({})).await.0, 200);
}
