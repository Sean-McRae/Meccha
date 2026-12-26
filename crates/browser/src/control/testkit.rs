//! Test scaffolding for the live-Chrome tests of the control plane and the
//! Browser tool: a fixture server, a handful of stand-in actions (the real
//! ones are the actions package/the input package's) and a stand-in GET /state (the dom package's), all over real
//! headless Chromium. Every live test skips with a printed reason when no
//! Chrome is found.

use super::{install, lock, wrap_routes, ControlState, Daemon, ProfileNaming, Wiring};
use crate::daemon_state::DaemonState;
use crate::dispatch::{Request, Router};
use crate::session::Browser;
use crate::LaunchConfig;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[path = "../../tests/browser/chrome_slot.rs"]
mod chrome_slot;

/// The Chrome to test with, once a slot for one is free.
pub fn chrome() -> Option<PathBuf> {
    chrome_slot::chrome(crate::find_chrome(None))
}

pub fn config(chrome: &Path, data: &Path) -> LaunchConfig {
    LaunchConfig {
        chrome_path: Some(chrome.to_path_buf()),
        // A test of a display that is gone wants a window there.
        headless: std::env::var_os("MECCHA_TEST_GONE").is_none().then_some(true),
        extra_args: std::env::var("MECCHA_TEST_CHROME_ARG").into_iter().collect(),
        data_dir: data.to_path_buf(),
        // No network in tests: extensions download on first use.
        extensions: false,
        ..LaunchConfig::default()
    }
}

/// Serves tests/fixtures/browser/ on 127.0.0.1 (one task per connection).
pub async fn fixture_server() -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/browser");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let root = root.clone();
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
                let path = head.split_whitespace().nth(1).unwrap_or("/").split('?').next().unwrap_or("/").to_string();
                let name = path.trim_start_matches('/');
                let file = (!name.contains("..") && !name.is_empty()).then(|| root.join(name));
                let (status, ctype, body) = match file.and_then(|f| std::fs::read(&f).ok().map(|b| (f, b))) {
                    Some((f, b)) => {
                        let ct = if f.extension().is_some_and(|e| e == "json") { "application/json" } else { "text/html; charset=utf-8" };
                        ("200 OK", ct, b)
                    }
                    None => ("404 Not Found", "text/plain", b"nope".to_vec()),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(&body).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    format!("http://127.0.0.1:{}", addr.port())
}



/// A daemon over `cfg` with every merged package, wrapped and locked
/// exactly like [`super::compose`].
pub fn daemon(cfg: LaunchConfig, naming: ProfileNaming) -> Daemon {
    let state = DaemonState::new(Browser::new(cfg));
    *state.ext::<ControlState>().naming.lock().unwrap() = naming;
    super::wire_packages(&state.ext::<Wiring>());
    super::link_packages(&state);
    let mut r = Router::with_stubs();
    install(&mut r);
    super::register_packages(&mut r);
    wrap_routes(&mut r);
    r.set_middleware(lock::middleware());
    Daemon { state, router: r }
}

/// `(status, json body)` of a call.
pub async fn call(d: &Daemon, req: Request) -> (u16, Value) {
    let r = d.call(req).await;
    let v = match &r.body {
        crate::dispatch::Body::Json(v) => v.clone(),
        crate::dispatch::Body::Text(t) | crate::dispatch::Body::Html(t) => Value::String(t.clone()),
        crate::dispatch::Body::Bytes { .. } => Value::Null,
    };
    (r.status, v)
}

pub async fn post(d: &Daemon, path: &str, client: Option<&str>, body: Value) -> (u16, Value) {
    call(d, Request::post(path, body).with_client(client.unwrap_or(""))).await
}

pub async fn get(d: &Daemon, path: &str, client: Option<&str>, query: &[(&str, &str)]) -> (u16, Value) {
    let mut r = Request::get(path).with_client(client.unwrap_or(""));
    for (k, v) in query {
        r = r.with_query(k, v);
    }
    call(d, r).await
}

pub async fn act(d: &Daemon, client: Option<&str>, action: &str, params: Value) -> (u16, Value) {
    post(d, "/act", client, json!({"action": action, "params": params})).await
}

/// Processes whose command line contains `needle` (not zombies).
pub fn processes_with(needle: &str) -> Vec<u32> {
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
