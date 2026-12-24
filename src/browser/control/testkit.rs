//! Test scaffolding for the live-Chrome tests of the control plane and the
//! Browser tool: a fixture server, a handful of stand-in actions (the real
//! ones are WP2/WP3's) and a stand-in GET /state (WP1's), all over real
//! headless Chromium. Every live test skips with a printed reason when no
//! Chrome is found.

use super::{install, lock, memory, wrap_routes, ControlState, Daemon, ProfileNaming, Wiring};
use crate::browser::daemon_state::DaemonState;
use crate::browser::dispatch::{handler, Request, Response, Router};
use crate::browser::session::Browser;
use crate::browser::traits::{Action, ActionCtx, ActionError, ActionResult, ParamKind, ParamSpec};
use crate::browser::LaunchConfig;
use futures_util::future::BoxFuture;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub fn chrome() -> Option<PathBuf> {
    match crate::browser::find_chrome(None) {
        Ok(p) => Some(p),
        Err(e) => {
            eprintln!("SKIP: no Chrome available for browser tests: {e}");
            None
        }
    }
}

pub fn config(chrome: &Path, data: &Path) -> LaunchConfig {
    LaunchConfig {
        chrome_path: Some(chrome.to_path_buf()),
        headless: Some(true),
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

fn str_param(p: &Map<String, Value>, k: &str) -> String {
    p.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

/// Stand-in `navigate{url}`.
pub struct Navigate;
static NAVIGATE_PARAMS: &[ParamSpec] = &[
    ParamSpec { name: "url", kind: ParamKind::Str, optional: false, default: None, description: "" },
    ParamSpec { name: "new_tab", kind: ParamKind::Bool, optional: false, default: Some("false"), description: "" },
];
impl Action for Navigate {
    fn name(&self) -> &'static str {
        "navigate"
    }
    fn description(&self) -> &'static str {
        "Navigate to URL"
    }
    fn params(&self) -> &'static [ParamSpec] {
        NAVIGATE_PARAMS
    }
    fn run<'a>(&'a self, ctx: &'a ActionCtx, p: Map<String, Value>) -> BoxFuture<'a, Result<ActionResult, ActionError>> {
        Box::pin(async move {
            let url = str_param(&p, "url");
            ctx.page.navigate(&url).await.map_err(ActionError::from)?;
            Ok(ActionResult::content(format!("Navigated to {url}")))
        })
    }
}

/// Stand-in `key_press{key}` (trusted CDP key events).
pub struct KeyPress;
static KEY_PARAMS: &[ParamSpec] = &[ParamSpec { name: "key", kind: ParamKind::Str, optional: false, default: None, description: "" }];
impl Action for KeyPress {
    fn name(&self) -> &'static str {
        "key_press"
    }
    fn description(&self) -> &'static str {
        "Press one key"
    }
    fn params(&self) -> &'static [ParamSpec] {
        KEY_PARAMS
    }
    fn run<'a>(&'a self, ctx: &'a ActionCtx, p: Map<String, Value>) -> BoxFuture<'a, Result<ActionResult, ActionError>> {
        Box::pin(async move {
            let key = str_param(&p, "key");
            for kind in ["keyDown", "keyUp"] {
                ctx.page
                    .send("Input.dispatchKeyEvent", json!({"type": kind, "key": key, "text": key}))
                    .await
                    .map_err(ActionError::from)?;
            }
            Ok(ActionResult::content(format!("pressed {key}")))
        })
    }
}

/// Stand-in `viewport_size`.
pub struct ViewportSize;
impl Action for ViewportSize {
    fn name(&self) -> &'static str {
        "viewport_size"
    }
    fn description(&self) -> &'static str {
        "Viewport size"
    }
    fn params(&self) -> &'static [ParamSpec] {
        &[]
    }
    fn run<'a>(&'a self, ctx: &'a ActionCtx, _p: Map<String, Value>) -> BoxFuture<'a, Result<ActionResult, ActionError>> {
        Box::pin(async move {
            let v = ctx.page.evaluate("JSON.stringify({width: innerWidth, height: innerHeight})").await.map_err(ActionError::from)?;
            Ok(ActionResult::content(v.as_str().unwrap_or("").to_string()))
        })
    }
}

/// Stand-in `wait{seconds}`.
pub struct Wait;
static WAIT_PARAMS: &[ParamSpec] = &[ParamSpec { name: "seconds", kind: ParamKind::Float, optional: false, default: Some("3"), description: "" }];
impl Action for Wait {
    fn name(&self) -> &'static str {
        "wait"
    }
    fn description(&self) -> &'static str {
        "Wait for x seconds."
    }
    fn params(&self) -> &'static [ParamSpec] {
        WAIT_PARAMS
    }
    fn run<'a>(&'a self, _ctx: &'a ActionCtx, p: Map<String, Value>) -> BoxFuture<'a, Result<ActionResult, ActionError>> {
        Box::pin(async move {
            let s = p.get("seconds").and_then(Value::as_f64).unwrap_or(3.0);
            tokio::time::sleep(Duration::from_secs_f64(s.max(0.0))).await;
            Ok(ActionResult::content(format!("Waited for {s} seconds")))
        })
    }
}

/// The stand-in actions.
pub fn actions() -> Vec<Arc<dyn Action>> {
    vec![Arc::new(Navigate), Arc::new(KeyPress), Arc::new(ViewportSize), Arc::new(Wait)]
}

/// Stand-in GET /state (WP1's real one builds the indexed DOM): url,
/// title, browser_dead and memory_keys of the focused tab.
pub async fn scaffold_state(st: Arc<DaemonState>, _req: Request) -> Response {
    let Some(inst) = st.instance() else {
        return Response::json(400, json!({"error": "no session; POST /start first"}));
    };
    let dead = st.session.lock().unwrap().browser_dead || !inst.is_alive();
    let page = match inst.focused_page().await {
        Ok(p) => p,
        Err(e) => return Response::ok(json!({"ok": false, "browser_dead": dead, "error": e.to_string()})),
    };
    // The real build walks the whole DOM (tens of ms at least); a bound
    // under that must be able to fire.
    tokio::time::sleep(Duration::from_millis(30)).await;
    let url = page.evaluate("location.href").await.unwrap_or(Value::Null);
    let title = page.evaluate("document.title").await.unwrap_or(Value::Null);
    Response::ok(json!({
        "ok": true, "url": url, "title": title, "browser_dead": dead,
        "memory_keys": memory::memory_keys(&st), "state": "[1]<button>PLAIN BUTTON</button>"
    }))
}

/// A daemon over `cfg` with the stand-in actions and GET /state, wrapped
/// and locked exactly like [`super::compose`].
pub fn daemon(cfg: LaunchConfig, naming: ProfileNaming) -> Daemon {
    let state = DaemonState::new(Browser::new(cfg));
    *state.ext::<ControlState>().naming.lock().unwrap() = naming;
    super::wire_packages(&state.ext::<Wiring>());
    state.ext::<Wiring>().add_action_source(Arc::new(actions));
    super::link_packages(&state);
    let mut r = Router::with_stubs();
    install(&mut r);
    super::register_packages(&mut r);
    r.set("GET", "/state", handler(scaffold_state));
    wrap_routes(&mut r);
    r.set_middleware(lock::middleware());
    Daemon { state, router: r }
}

/// `(status, json body)` of a call.
pub async fn call(d: &Daemon, req: Request) -> (u16, Value) {
    let r = d.call(req).await;
    let v = match &r.body {
        crate::browser::dispatch::Body::Json(v) => v.clone(),
        crate::browser::dispatch::Body::Text(t) | crate::browser::dispatch::Body::Html(t) => Value::String(t.clone()),
        crate::browser::dispatch::Body::Bytes { .. } => Value::Null,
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
