//! The browser core against real headless Chromium and a local fixture
//! server. Every test skips (passes with a printed reason) when no Chrome
//! is found. Nothing here talks to anything but 127.0.0.1.

use crate::chrome;
use meccha_browser::{
    Browser, BrowserError, BrowserEvent, EvalOptions, EventFilter, LaunchConfig, NavigateOptions, Page,
    ProfileMode, WaitUntil,
};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn config(chrome: &Path, data: &Path) -> LaunchConfig {
    LaunchConfig {
        chrome_path: Some(chrome.to_path_buf()),
        headless: Some(true),
        data_dir: data.to_path_buf(),
        // No network in tests: browser-use's extensions download on first use.
        extensions: false,
        ..LaunchConfig::default()
    }
}

/// A tiny concurrent HTTP server (one task per connection: a sequential
/// server head-of-line-blocks frames).
async fn fixture_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let port = addr.port();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let mut got = Vec::new();
                loop {
                    let n = match sock.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => n,
                    };
                    got.extend_from_slice(&buf[..n]);
                    if got.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&got).to_string();
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                let path = path.split('?').next().unwrap_or("/").to_string();
                let (status, body) = match path.as_str() {
                    "/" => ("200 OK", "<!doctype html><title>Home</title><h1 id=h>home</h1>".to_string()),
                    "/two" => (
                        "200 OK",
                        "<!doctype html><title>Two</title><script>window.__two = 2</script>".to_string(),
                    ),
                    "/slowimg" => {
                        // The document is quick; its image never finishes, so
                        // `load` never fires within a short wait.
                        ("200 OK", "<!doctype html><title>Slow</title><img src=/hang>".to_string())
                    }
                    "/hang" => {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        ("200 OK", String::new())
                    }
                    "/oopif" => (
                        "200 OK",
                        format!("<!doctype html><title>Parent</title><iframe src=\"http://oopif-b.test:{port}/two\"></iframe>"),
                    ),
                    "/favicon.ico" => ("404 Not Found", String::new()),
                    _ => ("404 Not Found", "nope".to_string()),
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    format!("http://127.0.0.1:{}", addr.port())
}

/// Processes whose command line contains `needle` (Linux /proc scan).
fn processes_with(needle: &str) -> Vec<u32> {
    #[cfg(windows)]
    return meccha_sys::proc::started_as(needle).into_iter().map(|pid| pid as u32).collect();
    #[cfg(not(windows))]
    {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return out;
    };
    for e in dir.flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if let Ok(cmd) = std::fs::read(e.path().join("cmdline")) {
            if String::from_utf8_lossy(&cmd).contains(needle) {
                // Skip zombies: they hold no resources and vanish on reap.
                let stat = std::fs::read_to_string(e.path().join("stat")).unwrap_or_default();
                let state = stat.rsplit(')').next().and_then(|s| s.split_whitespace().next());
                if state != Some("Z") {
                    out.push(pid);
                }
            }
        }
    }
    out
    }
}

async fn wait_no_processes(needle: &str) -> Vec<u32> {
    for _ in 0..100 {
        let left = processes_with(needle);
        if left.is_empty() {
            return left;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    processes_with(needle)
}

#[tokio::test]
async fn launch_navigate_evaluate() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let base = fixture_server().await;
    let browser = Browser::new(config(&chrome, data.path()));
    assert!(!browser.is_running(), "lazy: nothing launched yet");

    let page = browser.first_page().await.unwrap();
    let inst = page.instance().clone();
    assert!(inst.headless());
    assert!(inst.version()["product"].as_str().unwrap_or("").contains("Chrome"));

    let nav = page.navigate(&format!("{base}/")).await.unwrap();
    assert!(nav.loaded, "{nav:?}");
    assert!(nav.loader_id.is_some());
    assert_eq!(page.evaluate("document.title").await.unwrap(), json!("Home"));
    assert_eq!(page.url().await.unwrap(), format!("{base}/"));
    assert_eq!(
        page.evaluate("new Promise(r => setTimeout(() => r({a: [1, 2]}), 50))")
            .await
            .unwrap(),
        json!({"a": [1, 2]})
    );
    assert_eq!(page.evaluate("undefined").await.unwrap(), Value::Null);
    assert_eq!(page.evaluate("0/0").await.unwrap(), json!("NaN"));
    match page.evaluate("throw new Error('boom')").await {
        Err(BrowserError::Js { text, .. }) => assert!(text.contains("boom"), "{text}"),
        other => panic!("expected a JS error, got {other:?}"),
    }
    match page.evaluate("Promise.reject(new TypeError('nope'))").await {
        Err(BrowserError::Js { text, .. }) => assert!(text.contains("nope"), "{text}"),
        other => panic!("expected a JS error, got {other:?}"),
    }

    // The contract parity on the page: viewport, window geometry, no Headless token,
    // no webdriver flag.
    let probe = page
        .evaluate(
            "({w: innerWidth, h: innerHeight, dw: outerWidth - innerWidth, dh: outerHeight - innerHeight, \
              ua: navigator.userAgent, wd: navigator.webdriver, focus: document.hasFocus()})",
        )
        .await
        .unwrap();
    assert_eq!(probe["w"], 1280, "{probe}");
    assert_eq!(probe["h"], 800, "{probe}");
    assert_eq!(probe["dw"], 0, "{probe}");
    assert_eq!(probe["dh"], 87, "{probe}");
    assert!(!probe["ua"].as_str().unwrap().contains("Headless"), "{probe}");
    assert_eq!(probe["wd"], json!(false), "{probe}");

    // Navigation errors surface; a load that never completes reports it
    // without failing.
    match page.navigate("http://127.0.0.1:1/").await {
        Err(BrowserError::Navigation { reason, .. }) => assert!(reason.contains("ERR_"), "{reason}"),
        other => panic!("expected a navigation error, got {other:?}"),
    }
    let nav = page
        .navigate_with(
            &format!("{base}/slowimg"),
            NavigateOptions {
                timeout: Some(Duration::from_millis(700)),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!nav.loaded && nav.note.is_some(), "{nav:?}");
    let nav = page
        .navigate_with(
            &format!("{base}/two"),
            NavigateOptions {
                wait_until: WaitUntil::DomContentLoaded,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(nav.loaded);
    assert_eq!(page.evaluate("window.__two").await.unwrap(), json!(2));
    browser.shutdown().await.unwrap();
}

#[tokio::test]
async fn two_tabs_have_separate_sessions() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let base = fixture_server().await;
    let browser = Browser::new(config(&chrome, data.path()));
    let a = browser.new_page().await.unwrap();
    let b = browser.new_page().await.unwrap();
    assert_ne!(a.session_id(), b.session_id());
    assert_ne!(a.target_id(), b.target_id());
    assert_eq!(a.tab_id().len(), 4);

    let (ua, ub) = (format!("{base}/"), format!("{base}/two"));
    let (ra, rb) = tokio::join!(a.navigate(&ua), b.navigate(&ub));
    assert!(ra.unwrap().loaded && rb.unwrap().loaded);
    assert_eq!(a.evaluate("document.title").await.unwrap(), json!("Home"));
    assert_eq!(b.evaluate("document.title").await.unwrap(), json!("Two"));
    assert_eq!(a.evaluate("typeof window.__two").await.unwrap(), json!("undefined"));

    let inst = a.instance().clone();
    let targets = inst.refresh_targets().await.unwrap();
    for p in [&a, &b] {
        let t = targets.iter().find(|t| t.target_id == p.target_id()).unwrap();
        assert!(t.is_page() && t.ready);
        assert_eq!(t.session_id.as_deref(), Some(p.session_id()));
    }
    // Registry keeps the url current.
    let b_info = inst.registry().get(b.target_id()).unwrap();
    assert!(b_info.url.ends_with("/two"), "{b_info:?}");
    let pages = browser.pages().await.unwrap();
    assert!(pages.len() >= 2);

    b.close().await.unwrap();
    assert!(b.is_closed());
    match b.evaluate("1").await {
        Err(BrowserError::TargetGone { .. }) => {}
        other => panic!("expected TargetGone, got {other:?}"),
    }
    assert_eq!(a.evaluate("1 + 1").await.unwrap(), json!(2));
    browser.shutdown().await.unwrap();
}

#[tokio::test]
async fn events_reach_subscribers_and_handlers_may_send() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let base = fixture_server().await;
    let browser = Browser::new(config(&chrome, data.path()));
    let page = browser.new_page().await.unwrap();

    // Lifecycle events for this session.
    let mut life = page.subscribe(EventFilter::method("Page.lifecycleEvent"));
    page.navigate(&format!("{base}/")).await.unwrap();
    let mut names = Vec::new();
    while let Some(ev) = life.try_recv() {
        assert_eq!(ev.session_id.as_deref(), Some(page.session_id()));
        names.push(ev.params["name"].as_str().unwrap_or("").to_string());
    }
    assert!(names.iter().any(|n| n == "load"), "{names:?}");

    // Console events after Runtime.enable.
    let mut console = page.subscribe(EventFilter::method("Runtime.consoleAPICalled"));
    page.send("Runtime.enable", Value::Null).await.unwrap();
    page.evaluate("console.log('hello from page')").await.unwrap();
    let ev = console
        .wait_for(Duration::from_secs(5), |e| {
            e.params["args"][0]["value"] == json!("hello from page")
        })
        .await
        .unwrap();
    assert!(ev.is_some());

    // The contract's deadlock scenario: a dialog handler that sends a command and
    // awaits it while the triggering call is still blocked.
    let mut dialogs = page.subscribe(EventFilter::method("Page.javascriptDialogOpening"));
    let handler_page: Page = page.clone();
    let handler = tokio::spawn(async move {
        let ev = dialogs.recv().await.expect("dialog event");
        handler_page
            .send("Page.handleJavaScriptDialog", json!({"accept": true, "promptText": "typed"}))
            .await
            .expect("handler's own command answered");
        ev.params["message"].as_str().unwrap_or("").to_string()
    });
    let answer = page
        .evaluate_with(
            "prompt('your name?')",
            EvalOptions {
                timeout: Some(Duration::from_secs(10)),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(answer, json!("typed"));
    assert_eq!(handler.await.unwrap(), "your name?");

    // An idle subscriber that never reads does not hold anything up.
    let _idle = page.cdp().subscribe(EventFilter::any());
    for _ in 0..3 {
        page.navigate(&format!("{base}/two")).await.unwrap();
    }
    assert_eq!(page.evaluate("document.title").await.unwrap(), json!("Two"));
    browser.shutdown().await.unwrap();
}

#[tokio::test]
async fn command_timeout_does_not_wedge_later_commands() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let browser = Browser::new(config(&chrome, data.path()));
    let page = browser.new_page().await.unwrap();
    let err = page
        .evaluate_with(
            "new Promise(() => {})",
            EvalOptions {
                timeout: Some(Duration::from_millis(300)),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(err.is_timeout(), "{err:?}");
    for i in 0..5 {
        assert_eq!(page.evaluate(&format!("{i} * 2")).await.unwrap(), json!(i * 2));
    }
    assert_eq!(page.cdp().pending_count(), 0);
    browser.shutdown().await.unwrap();
}

#[tokio::test]
async fn killed_browser_surfaces_errors_and_restarts() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let base = fixture_server().await;
    let browser = Browser::new(config(&chrome, data.path()));
    let page = browser.new_page().await.unwrap();
    page.navigate(&format!("{base}/")).await.unwrap();
    let inst = page.instance().clone();
    let pid = inst.pid();
    let profile = inst.user_data_dir().to_path_buf();

    // Kill the Chrome we spawned (and only it), the way a crash would.
    meccha_sys::proc::kill(pid as i32);
    tokio::time::timeout(Duration::from_secs(10), inst.wait_exit())
        .await
        .expect("exit noticed");
    assert!(!inst.is_alive());
    assert!(inst.exit_status().unwrap().contains(&pid.to_string()));
    match page.evaluate("1").await {
        Err(e @ BrowserError::BrowserDead(_)) => assert!(e.is_browser_dead()),
        other => panic!("expected BrowserDead, got {other:?}"),
    }
    match page.navigate(&format!("{base}/")).await {
        Err(BrowserError::BrowserDead(_)) => {}
        other => panic!("expected BrowserDead, got {other:?}"),
    }
    assert!(!browser.is_running());
    let left = wait_no_processes(&profile.to_string_lossy()).await;
    assert!(left.is_empty(), "helpers outlived the killed browser: {left:?}");

    // The next use launches a fresh browser.
    let page2 = browser.new_page().await.unwrap();
    assert_ne!(page2.instance().pid(), pid);
    page2.navigate(&format!("{base}/two")).await.unwrap();
    assert_eq!(page2.evaluate("document.title").await.unwrap(), json!("Two"));

    // A crashed renderer fails that tab, not the browser.
    let _ = page2
        .send_timeout("Page.crash", Value::Null, Duration::from_secs(2))
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let r = page2.evaluate("1").await;
    assert!(r.is_err(), "a crashed tab must not evaluate: {r:?}");
    let page3 = browser.new_page().await.unwrap();
    assert_eq!(page3.evaluate("3").await.unwrap(), json!(3));
    browser.shutdown().await.unwrap();
}

#[tokio::test]
async fn shutdown_and_drop_leave_no_process() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let browser = Browser::new(config(&chrome, data.path()));
    let page = browser.new_page().await.unwrap();
    let inst = page.instance().clone();
    let profile = inst.user_data_dir().to_path_buf();
    let needle = profile.to_string_lossy().to_string();
    assert!(inst.profile_is_temporary());
    assert!(!processes_with(&needle).is_empty(), "Chrome should be running");
    browser.shutdown().await.unwrap();
    assert!(!inst.is_alive());
    let left = wait_no_processes(&needle).await;
    assert!(left.is_empty(), "processes left after shutdown: {left:?}");
    assert!(!profile.exists(), "temporary profile not removed");
    assert!(page.evaluate("1").await.unwrap_err().is_browser_dead());
    drop((page, inst));

    // Dropping the last reference kills it too.
    let browser = Browser::new(config(&chrome, data.path()));
    let page = browser.new_page().await.unwrap();
    let profile = page.instance().user_data_dir().to_path_buf();
    let needle = profile.to_string_lossy().to_string();
    drop(page);
    drop(browser);
    let left = wait_no_processes(&needle).await;
    assert!(left.is_empty(), "processes left after drop: {left:?}");
    assert!(!profile.exists());
}

#[tokio::test]
async fn concurrent_starts_share_one_browser() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let browser = Browser::new(config(&chrome, data.path()));
    let b2 = Arc::clone(&browser);
    let (x, y) = tokio::join!(browser.start(), b2.start());
    assert_eq!(x.unwrap().pid(), y.unwrap().pid());
    browser.shutdown().await.unwrap();
}

/// A program that does `first` and then is Chrome.
#[cfg(unix)]
fn stand_in(dir: &Path, name: &str, first: &str, chrome: &Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{first}\nexec '{}' \"$@\"\n", chrome.display())).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[cfg(unix)]
#[tokio::test]
async fn a_slow_start_is_waited_for_and_an_ended_one_said_at_once() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let mut cfg = config(&stand_in(data.path(), "slow", "sleep 2", &chrome), data.path());
    // Far shorter than the start takes.
    cfg.launch_timeout = Duration::from_millis(600);
    let slow = Browser::new(cfg);
    slow.start().await.expect("waited for");
    slow.shutdown().await.unwrap();

    let began = std::time::Instant::now();
    let ended = Browser::new(config(&stand_in(data.path(), "ends", "exit 3", &chrome), data.path())).start().await.err().unwrap().to_string();
    assert!(ended.contains("exited") && began.elapsed() < Duration::from_secs(20), "{ended} after {:?}", began.elapsed());

    let mut cfg = config(&stand_in(data.path(), "stuck", "case \"$*\" in *--version*) exit 0;; esac; exec sleep 600", &chrome), data.path());
    cfg.launch_timeout = Duration::from_millis(200);
    let stuck = Browser::new(cfg).start().await.err().unwrap().to_string();
    assert!(stuck.contains("has done nothing"), "{stuck}");
}

#[cfg(unix)]
#[tokio::test]
async fn browsers_start_one_after_another() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let log = data.path().join("starts");
    let noted = stand_in(data.path(), "noted", &format!("case \"$*\" in *--remote-debugging*) date +%s%N >> '{}';; esac", log.display()), &chrome);
    let (a, b) = (Browser::new(config(&noted, data.path())), Browser::new(config(&noted, data.path())));
    let now = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let start = |browser: Arc<Browser>| async move {
        browser.start().await.unwrap();
        now()
    };
    let (x, y) = tokio::join!(start(a.clone()), start(b.clone()));
    let begun: Vec<u128> = std::fs::read_to_string(&log).unwrap().lines().filter_map(|l| l.trim().parse().ok()).collect();
    if let [_, second] = begun[..] {
        assert!(second + 100_000_000 > x.min(y), "the second began {} ms before the first was there", (x.min(y) - second) / 1_000_000);
    }
    a.shutdown().await.unwrap();
    b.shutdown().await.unwrap();
}

#[tokio::test]
async fn extensions_run_in_a_place_of_its_own_too() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let base = fixture_server().await;
    let mut cfg = config(&chrome, data.path());
    // Small ones where the usual three are kept: nothing is fetched.
    cfg.extensions = true;
    cfg.extension_cache = data.path().join("extensions");
    for ext in meccha_browser::extensions::DEFAULT_EXTENSIONS {
        let dir = cfg.extension_cache.join(ext.id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("manifest.json"), r#"{"manifest_version":3,"name":"t","version":"1","content_scripts":[{"matches":["<all_urls>"],"js":["c.js"]}]}"#).unwrap();
        std::fs::write(dir.join("c.js"), "document.documentElement.dataset.seen = 'yes'").unwrap();
    }
    let browser = Browser::new(cfg);
    let inst = browser.start().await.unwrap();
    let everywhere = inst.extensions_everywhere().await;
    let place = inst.new_place().await.unwrap();
    let page = inst.new_page_in(Some(&place), None).await.unwrap();
    page.navigate(&format!("{base}/")).await.unwrap();
    let seen = page.evaluate("document.documentElement.dataset.seen || ''").await.unwrap();
    eprintln!("{}: in every place: {everywhere}", inst.version()["product"]);
    assert_eq!(seen == json!("yes"), everywhere, "{seen}");
    browser.shutdown().await.unwrap();
}

#[tokio::test]
async fn persistent_profile_survives_restart() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let profile_root = tempfile::tempdir().unwrap();
    let base = fixture_server().await;
    let mut cfg = config(&chrome, data.path());
    cfg.profile = ProfileMode::Persistent(profile_root.path().join("browser-use-user-data-dir-persistent"));
    let browser = Browser::new(cfg);
    let page = browser.first_page().await.unwrap();
    page.navigate(&format!("{base}/")).await.unwrap();
    page.evaluate("localStorage.setItem('k', 'kept'); document.cookie = 'c=1; max-age=3600'; 1")
        .await
        .unwrap();
    browser.shutdown().await.unwrap();
    assert!(profile_root.path().join("browser-use-user-data-dir-persistent").exists());

    let page = browser.first_page().await.unwrap();
    page.navigate(&format!("{base}/")).await.unwrap();
    assert_eq!(page.evaluate("localStorage.getItem('k')").await.unwrap(), json!("kept"));
    assert_eq!(page.evaluate("document.cookie").await.unwrap(), json!("c=1"));
    browser.shutdown().await.unwrap();
}

#[tokio::test]
async fn oopifs_get_their_own_sessions_under_the_page() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let base = fixture_server().await;
    let port = base.rsplit(':').next().unwrap().to_string();
    let mut cfg = config(&chrome, data.path());
    // Two registrable domains, so Chrome isolates the child (the contract conftest).
    cfg.extra_args
        .push("--host-resolver-rules=MAP oopif-a.test 127.0.0.1, MAP oopif-b.test 127.0.0.1".into());
    let browser = Browser::new(cfg);
    let page = browser.new_page().await.unwrap();
    page.navigate(&format!("http://oopif-a.test:{port}/oopif")).await.unwrap();
    let inst = page.instance().clone();
    let mut child = None;
    for _ in 0..100 {
        child = inst.targets().into_iter().find(|t| {
            t.kind == "iframe"
                && t.ready
                && t.parent_session_id.as_deref() == Some(page.session_id())
                && t.url.contains("oopif-b.test")
        });
        if child.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let child = child.expect("the cross-site iframe became its own attached target");
    let sid = inst.session_for_target(&child.target_id).unwrap();
    assert_ne!(sid, page.session_id());
    let r = page
        .cdp()
        .send(
            "Runtime.evaluate",
            json!({"expression": "document.title", "returnByValue": true}),
            Some(&sid),
        )
        .await
        .unwrap();
    assert_eq!(meccha_browser::session::remote_value(&r, true).unwrap(), json!("Two"));
    browser.shutdown().await.unwrap();
}

#[tokio::test]
async fn lifecycle_events_focus_and_parity_setup() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let base = fixture_server().await;
    let browser = Browser::new(config(&chrome, data.path()));
    let first = browser.first_page().await.unwrap();
    let inst = first.instance().clone();
    assert_eq!(inst.focused_target().as_deref(), Some(first.target_id()));
    let mut events = inst.events();

    let second = browser.new_page().await.unwrap();
    second.navigate(&format!("{base}/two")).await.unwrap();
    inst.set_focus(second.target_id());
    second.close().await.unwrap();

    let mut seen = Vec::new();
    while let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(500), events.recv()).await {
        seen.push(ev);
    }
    let has = |f: &dyn Fn(&BrowserEvent) -> bool| seen.iter().any(f);
    let id = second.target_id().to_string();
    assert!(has(&|e| matches!(e, BrowserEvent::TabCreated { target_id, .. } if *target_id == id)), "{seen:?}");
    assert!(has(&|e| matches!(e, BrowserEvent::TargetAttached { target, .. } if target.target_id == id)), "{seen:?}");
    assert!(has(&|e| matches!(e, BrowserEvent::NavigationComplete { target_id, loaded: true, .. } if *target_id == id)), "{seen:?}");
    assert!(has(&|e| matches!(e, BrowserEvent::FocusChanged { target_id } if *target_id == id)), "{seen:?}");
    assert!(has(&|e| matches!(e, BrowserEvent::TabClosed { target_id } if *target_id == id)), "{seen:?}");
    // The focused tab is gone: focus falls back to an open one.
    let focused = inst.focused_page().await.unwrap();
    assert_eq!(focused.target_id(), first.target_id());

    // Same as at start: the geometry script only on the tab focused at start;
    // the viewport on every tab; clipboard permission granted.
    first.navigate(&format!("{base}/")).await.unwrap();
    let third = browser.new_page().await.unwrap();
    third.navigate(&format!("{base}/")).await.unwrap();
    let geo = "outerHeight - innerHeight";
    assert_eq!(first.evaluate(geo).await.unwrap(), json!(87));
    assert_ne!(third.evaluate(geo).await.unwrap(), json!(87));
    assert_eq!(third.evaluate("innerWidth").await.unwrap(), json!(1280));
    let perm = first
        .evaluate("navigator.permissions.query({name: 'clipboard-read'}).then(p => p.state)")
        .await
        .unwrap();
    assert_eq!(perm, json!("granted"));
    browser.shutdown().await.unwrap();
    let mut stopped = false;
    while let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(500), events.recv()).await {
        stopped |= matches!(ev, BrowserEvent::BrowserStopped { .. });
    }
    assert!(stopped);
}

/// Downloads browser-use's three extensions from Google's CRX service into a
/// temporary cache and launches with them. Network: run by hand with
/// `cargo test --test browser_core -- --ignored extensions`.
#[tokio::test]
#[ignore]
async fn extensions_download_and_load() {
    let Some(chrome) = chrome() else { return };
    let data = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let mut cfg = config(&chrome, data.path());
    cfg.extensions = true;
    cfg.extension_cache = cache.path().to_path_buf();
    let browser = Browser::new(cfg);
    let page = browser.first_page().await.unwrap();
    let dirs = page.instance().extension_dirs().to_vec();
    assert_eq!(dirs.len(), 3, "{dirs:?}");
    for d in &dirs {
        assert!(d.join("manifest.json").exists());
    }
    let bg = cache.path().join("edibdbjcniadpccecjdfdjjppcpchdlm/data/background.js");
    if let Ok(text) = std::fs::read_to_string(&bg) {
        eprintln!("cookie extension patched: {}", text.contains("ensureWhitelistStorage"));
    }
    // Chrome lists every loaded extension on chrome://extensions-internals
    // (reachable thanks to --extensions-on-chrome-urls).
    let mut loaded: Vec<String> = Vec::new();
    for _ in 0..20 {
        page.navigate("chrome://extensions-internals/").await.unwrap();
        let text = page
            .evaluate("document.body ? document.body.innerText : ''")
            .await
            .unwrap();
        let list: Value = serde_json::from_str(text.as_str().unwrap_or("[]")).unwrap_or(json!([]));
        loaded = list
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| e["location"] == "COMMAND_LINE" || e["location"] == "UNPACKED")
            .filter(|e| e["disable_reasons"].as_array().is_none_or(|r| r.is_empty()))
            .filter_map(|e| e["name"].as_str().map(str::to_string))
            .collect();
        if loaded.len() >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    eprintln!("loaded extensions: {loaded:?}");
    assert_eq!(loaded.len(), 3, "{loaded:?}");
    browser.shutdown().await.unwrap();
}
