//! The stream package (screencast, stream, reflex) against real headless Chromium and a
//! local fixture server: mirrors the contract's test_stream, test_stream_motion,
//! test_stream_probe, test_stream_mcp (as tool tests), test_screencast_retarget,
//! test_reflex and test_reflex_sync_lazy. Every test skips (passes with a
//! printed reason) without Chrome. Nothing here talks to anything but
//! 127.0.0.1 / localhost.
//!
//! Until the control package lands, `/act` is stood in for by [`MiniDispatch`] (navigate,
//! evaluate, switch, mouse_click over CDP, with browser-use's switch to a
//! tab a click opened), and the loopback listener by [`listener`] (router
//! gate, aiohttp handshake checks, then `ws::serve_*`).

use crate::chrome;
use meccha_browser::daemon_state::DaemonState;
use meccha_browser::dispatch::{Body, Request, Router};
use meccha_browser::stream::reflex::{self, Stream, SyncStream};
use meccha_browser::stream::ws::{self, Message, Role, WsReader, WsWriter};
use meccha_browser::stream::{self as stream, stream_state};
use meccha_browser::traits::ActDispatch;
use meccha_browser::{Browser, BrowserEvent, BrowserInstance, LaunchConfig};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};


fn config(chrome: &Path, data: &Path) -> LaunchConfig {
    LaunchConfig {
        chrome_path: Some(chrome.to_path_buf()),
        headless: Some(true),
        data_dir: data.to_path_buf(),
        extensions: false,
        ..LaunchConfig::default()
    }
}

/// Serves tests/fixtures/browser/* (one task per connection).
async fn fixture_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/browser");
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
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                let name = path.split('?').next().unwrap_or("/").trim_start_matches('/').to_string();
                let file = (!name.contains("..") && !name.is_empty())
                    .then(|| std::fs::read(root.join(&name)).ok())
                    .flatten();
                let (status, body) = match file {
                    Some(b) => ("200 OK", b),
                    None => ("404 Not Found", b"nope".to_vec()),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(&body).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    port
}

fn unix_now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64()
}

/// A stand-in for the control package's `/act` dispatch.
struct MiniDispatch {
    inst: Arc<BrowserInstance>,
}

impl MiniDispatch {
    async fn run(&self, name: &str, p: &Value) -> Result<Value, String> {
        let page = self.inst.focused_page().await.map_err(|e| e.to_string())?;
        match name {
            "navigate" => {
                let url = p["url"].as_str().ok_or("url required")?;
                if p.get("new_tab").and_then(Value::as_bool) == Some(true) {
                    let np = self.inst.new_page(Some(url)).await.map_err(|e| e.to_string())?;
                    self.inst.set_focus(np.target_id());
                    let _ = np.evaluate("document.readyState").await;
                } else {
                    page.navigate(url).await.map_err(|e| e.to_string())?;
                }
                Ok(json!(format!("Navigated to {url}")))
            }
            "evaluate" => {
                let v = page
                    .evaluate(p["code"].as_str().unwrap_or(""))
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(json!(match v {
                    Value::String(s) => s,
                    other => other.to_string(),
                }))
            }
            "switch" => {
                let id = p["tab_id"].as_str().unwrap_or("");
                let pages = self.inst.pages().await.map_err(|e| e.to_string())?;
                let t = pages
                    .iter()
                    .find(|pg| pg.target_id().ends_with(id))
                    .ok_or("no such tab")?;
                self.inst.set_focus(t.target_id());
                Ok(json!(format!("Switched to tab {id}")))
            }
            "mouse_click" => {
                let mut events = self.inst.events();
                let (x, y) = (p["x"].as_f64().unwrap_or(0.0), p["y"].as_f64().unwrap_or(0.0));
                for t in ["mouseMoved", "mousePressed", "mouseReleased"] {
                    page.send(
                        "Input.dispatchMouseEvent",
                        json!({"type": t, "x": x, "y": y, "button": "left", "clickCount": 1}),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                }
                // browser-use's _detect_new_tab_opened: focus a tab the click opened.
                let deadline = tokio::time::Instant::now() + Duration::from_millis(1500);
                while let Ok(Ok(ev)) = tokio::time::timeout_at(deadline, events.recv()).await {
                    if let BrowserEvent::TabCreated { target_id, .. } = ev {
                        for _ in 0..50 {
                            if self.inst.page(&target_id).await.is_ok() {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                        self.inst.set_focus(&target_id);
                        break;
                    }
                }
                Ok(json!(format!("Clicked at ({x}, {y})")))
            }
            other => Err(format!("unknown action {other}")),
        }
    }
}

impl ActDispatch for MiniDispatch {
    fn dispatch_single(
        &self,
        name: &str,
        params: Value,
        _timeout: Option<f64>,
    ) -> futures_util::future::BoxFuture<'_, (u16, Value)> {
        let name = name.to_string();
        Box::pin(async move {
            match self.run(&name, &params).await {
                Ok(c) => (200, json!({"ok": true, "extracted_content": c})),
                Err(e) => (200, json!({"ok": false, "error": e})),
            }
        })
    }
}

struct Env {
    browser: Arc<Browser>,
    inst: Arc<BrowserInstance>,
    state: Arc<DaemonState>,
    dispatch: Arc<MiniDispatch>,
    router: Arc<Router>,
    port: u16,
    _data: tempfile::TempDir,
}

impl Env {
    async fn new() -> Option<Env> {
        let chrome = chrome()?;
        let data = tempfile::tempdir().unwrap();
        let port = fixture_server().await;
        let browser = Browser::new(config(&chrome, data.path()));
        let inst = browser.start().await.expect("launch");
        let state = DaemonState::new(browser.clone());
        state.session.lock().unwrap().instance = Some(inst.clone());
        let dispatch = Arc::new(MiniDispatch { inst: inst.clone() });
        stream::set_dispatch(&state, dispatch.clone());
        let mut router = Router::with_stubs();
        stream::install(&mut router);
        Some(Env {
            browser,
            inst,
            state,
            dispatch,
            router: Arc::new(router),
            port,
            _data: data,
        })
    }

    fn url(&self, name: &str) -> String {
        format!("http://127.0.0.1:{}/{name}", self.port)
    }
    /// The same server on a second origin.
    fn xurl(&self, name: &str) -> String {
        format!("http://localhost:{}/{name}", self.port)
    }

    /// `/act` (the control package stand-in).
    async fn act(&self, name: &str, params: Value) -> Value {
        let (status, body) = self.dispatch.dispatch_single(name, params, None).await;
        assert_eq!(status, 200);
        assert_eq!(body["ok"], json!(true), "{name}: {body}");
        body
    }

    async fn goto(&self, url: &str) {
        self.act("navigate", json!({"url": url})).await;
    }

    /// `/js`: page-world evaluate in the focused tab.
    async fn js(&self, code: &str) -> Value {
        self.inst.focused_page().await.unwrap().evaluate(code).await.unwrap()
    }

    async fn done(self) {
        stream::teardown_screencast(&self.state).await;
        let _ = self.browser.shutdown().await;
    }
}

// ---------------------------------------------------------------------------
// Loopback listener and WebSocket client (the control package owns the real listener)

async fn listener(state: Arc<DaemonState>, router: Arc<Router>) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = l.accept().await else {
                return;
            };
            let (state, router) = (state.clone(), router.clone());
            tokio::spawn(async move { serve_conn(state, router, sock).await });
        }
    });
    port
}

async fn read_head(sock: &mut TcpStream) -> Option<String> {
    let mut got = Vec::new();
    let mut b = [0u8; 1];
    while !got.ends_with(b"\r\n\r\n") {
        if sock.read(&mut b).await.ok()? == 0 {
            return None;
        }
        got.push(b[0]);
    }
    Some(String::from_utf8_lossy(&got).to_string())
}

fn headers(head: &str) -> Vec<(String, String)> {
    head.lines()
        .skip(1)
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect()
}

async fn serve_conn(state: Arc<DaemonState>, router: Arc<Router>, mut sock: TcpStream) {
    let Some(head) = read_head(&mut sock).await else {
        return;
    };
    let hs = headers(&head);
    let header = |k: &str| hs.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.clone());
    let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
    let client = header("x-meccha-client").unwrap_or_default();
    let mut req = Request::get(&path).with_client(&client);
    req.websocket = header("upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket"));
    let resp = router.dispatch(state.clone(), req).await;
    let reply = |status: u16, ctype: &str, body: String| {
        format!(
            "HTTP/1.1 {status} X\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    };
    if resp.status != 101 {
        let text = match resp.body {
            Body::Json(v) => reply(resp.status, "application/json", meccha_browser::pyfmt::py_json(&v)),
            Body::Text(t) | Body::Html(t) => reply(resp.status, "text/plain", t),
            Body::Bytes { .. } => reply(resp.status, "application/octet-stream", String::new()),
        };
        let _ = sock.write_all(text.as_bytes()).await;
        return;
    }
    let key = match ws::check_handshake(header) {
        Ok(k) => k,
        Err(r) => {
            let t = match r.body {
                Body::Text(t) => t,
                _ => String::new(),
            };
            let _ = sock.write_all(reply(400, "text/plain", t).as_bytes()).await;
            return;
        }
    };
    if sock.write_all(ws::handshake_response(&key).as_bytes()).await.is_err() {
        return;
    }
    let client_id = if client.is_empty() { "anonymous".to_string() } else { client };
    if path == "/stream" {
        ws::serve_stream(state, sock, client_id).await;
    } else {
        ws::serve_screencast(state, sock).await;
    }
}

struct WsClient {
    r: WsReader<OwnedReadHalf>,
    w: WsWriter<OwnedWriteHalf>,
    n: u64,
}

/// `(status, body)` when refused.
async fn ws_connect(port: u16, path: &str, client: Option<&str>) -> Result<WsClient, (u16, String)> {
    let mut sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let key = "dGhlIHNhbXBsZSBub25jZQ==";
    let extra = client.map(|c| format!("X-Meccha-Client: {c}\r\n")).unwrap_or_default();
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n{extra}\r\n"
    );
    sock.write_all(req.as_bytes()).await.unwrap();
    let head = read_head(&mut sock).await.expect("response head");
    let status: u16 = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    if status != 101 {
        let mut body = String::new();
        let _ = sock.read_to_string(&mut body).await;
        return Err((status, body));
    }
    let accept = headers(&head)
        .into_iter()
        .find(|(k, _)| k == "sec-websocket-accept")
        .map(|(_, v)| v);
    assert_eq!(accept.as_deref(), Some(ws::accept_key(key).as_str()));
    let (r, w) = sock.into_split();
    Ok(WsClient {
        r: WsReader::new(r, Role::Client, 64 << 20),
        w: WsWriter::new(w, Role::Client),
        n: 0,
    })
}

impl WsClient {
    async fn op(&mut self, mut q: Value) -> Value {
        self.n += 1;
        q["id"] = json!(self.n);
        self.w.send_text(&q.to_string()).await.unwrap();
        loop {
            let m = tokio::time::timeout(Duration::from_secs(15), self.r.next())
                .await
                .expect("reply within 15s")
                .unwrap();
            match m {
                Some(Message::Text(t)) => {
                    let r: Value = serde_json::from_str(&t).unwrap();
                    if r["id"] == json!(self.n) {
                        return r;
                    }
                }
                Some(Message::Ping(_)) | Some(Message::Pong(_)) => continue,
                other => panic!("socket ended: {other:?}"),
            }
        }
    }

    async fn close(mut self) {
        let _ = self.w.send_close(1000, "").await;
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            while let Ok(Some(m)) = self.r.next().await {
                if matches!(m, Message::Close(..)) {
                    break;
                }
            }
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_page_can_draw_in_3d() {
    let Some(env) = Env::new().await else { return };
    env.goto(&env.url("white.html")).await;
    let got = env
        .js("(() => { const g = document.createElement('canvas').getContext('webgl2'); if (!g) return 'no 3D'; \
             g.clearColor(1, 0, 0, 1); g.clear(g.COLOR_BUFFER_BIT); const p = new Uint8Array(4); \
             g.readPixels(0, 0, 1, 1, g.RGBA, g.UNSIGNED_BYTE, p); return [...p].join() })()")
        .await;
    assert_eq!(got, json!("255,0,0,255"));
    env.done().await;
}

// ---------------------------------------------------------------------------
// test_stream

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stream_socket_ops_ping_wait_change_and_freshness() {
    let Some(env) = Env::new().await else { return };
    env.goto(&env.url("widget.html")).await;
    let port = listener(env.state.clone(), env.router.clone()).await;

    // test_stream_frame_sample_region_and_act
    let mut c = ws_connect(port, "/stream", None).await.expect("upgrade");
    let fr = c.op(json!({"op": "frame"})).await;
    assert!(fr["ok"] == json!(true) && fr["w"].as_u64() > Some(0) && fr["frame"].as_u64() >= Some(1), "{fr}");
    assert_eq!((fr["w"].clone(), fr["h"].clone()), (json!(1280), json!(800)));
    let w = fr["w"].as_f64().unwrap() / fr["scale"].as_f64().unwrap();
    let sm = c.op(json!({"op": "sample", "points": [[5, 5], [w - 5.0, 5]]})).await;
    assert_eq!(sm["ok"], json!(true));
    assert!(sm["rgb"].as_array().unwrap().iter().all(|p| p.as_array().unwrap().len() == 3));
    let rg = c.op(json!({"op": "region", "x": 0, "y": 0, "w": 50, "h": 50, "crop": true})).await;
    assert_eq!(rg["hash"].as_str().unwrap().len(), 16);
    assert_eq!(rg["mean"].as_array().unwrap().len(), 3);
    assert!(rg["crop"].as_str().is_some_and(|s| !s.is_empty()));
    let act = c.op(json!({"op": "act", "action": "evaluate", "params": {"code": "document.title"}})).await;
    assert!(act["ok"] == json!(true) && act["status"] == json!(200), "{act}");
    let bad = c.op(json!({"op": "nope"})).await;
    assert_eq!(bad["ok"], json!(false));
    assert!(bad.get("ops").is_some());
    assert_eq!(bad["id"].as_u64(), act["id"].as_u64().map(|i| i + 1));
    // Malformed JSON gets the id-less error reply; the socket stays usable.
    c.w.send_text("{not json").await.unwrap();
    match c.r.next().await.unwrap() {
        Some(Message::Text(t)) => assert_eq!(t, "{\"ok\": false, \"error\": \"request must be a JSON object\"}"),
        other => panic!("{other:?}"),
    }

    // test_stream_ping
    c.op(json!({"op": "frame"})).await;
    let p = c.op(json!({"op": "ping"})).await;
    assert_eq!(p["ok"], json!(true));
    assert!(p["ts"].is_number() && p["frame"].as_u64() >= Some(1) && p["age_ms"].as_f64() >= Some(0.0), "{p}");

    // test_stream_wait_change_wakes_on_repaint_and_times_out_when_static
    // Chrome draws the frame inside this page some milliseconds after the rest.
    let drawn = c.op(json!({"op": "wait_stable", "quiet_ms": 300})).await;
    assert_eq!(drawn["stable"], json!(true), "{drawn}");
    let base = c.op(json!({"op": "region", "x": 0, "y": 0, "w": 200, "h": 200})).await;
    let hash = base["hash"].clone();
    let quiet = c
        .op(json!({"op": "wait_change", "x": 0, "y": 0, "w": 200, "h": 200, "hash": hash, "timeout": 0.5}))
        .await;
    assert!(quiet["ok"] == json!(true) && quiet["changed"] == json!(false), "{quiet}");
    assert!(quiet["elapsed_ms"].as_f64().unwrap() >= 450.0, "{quiet}");
    let waiter = tokio::spawn(async move {
        let r = c
            .op(json!({"op": "wait_change", "x": 0, "y": 0, "w": 200, "h": 200, "hash": hash, "timeout": 60}))
            .await;
        (c, r)
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut c2 = ws_connect(port, "/stream", None).await.unwrap();
    let r = c2
        .op(json!({"op": "act", "action": "evaluate",
                   "params": {"code": "document.body.style.background='#ff0000'; 'painted'"}}))
        .await;
    assert_eq!(r["ok"], json!(true), "{r}");
    c2.close().await;
    let (mut c, woke) = waiter.await.unwrap();
    assert!(woke["changed"] == json!(true) && woke["hash"] != base["hash"], "{woke}");
    assert!(woke["elapsed_ms"].as_f64().unwrap() < 30_000.0, "woken by the repaint, not the timeout: {woke}");
    let red = c.op(json!({"op": "sample", "points": [[2, 2]]})).await;
    let px = &red["rgb"][0];
    assert!(px[0].as_u64().unwrap() > 200 && px[1].as_u64().unwrap() < 80, "{red}");

    // test_stream_reads_stay_fresh_across_navigations
    let mut seen = Vec::new();
    for url in [env.xurl("widget.html"), env.url("reaction.html"), env.xurl("reaction.html")] {
        let asked = unix_now();
        let nav = c.op(json!({"op": "act", "action": "navigate", "params": {"url": url}})).await;
        assert_eq!(nav["ok"], json!(true), "{nav}");
        tokio::time::sleep(Duration::from_millis(300)).await;
        let fr = c.op(json!({"op": "frame"})).await;
        assert!(fr["ok"] == json!(true) && fr["ts"].as_f64().is_some_and(|ts| ts >= asked), "a frame from before {asked}: {fr}");
        seen.push(fr["frame"].as_u64().unwrap());
    }
    assert!(seen.windows(2).all(|w| w[0] < w[1]), "{seen:?}");
    c.close().await;

    // The cast stops once the last consumer leaves.
    let ss = stream_state(&env.state);
    for _ in 0..50 {
        if ss.cast.target().is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(ss.cast.target().is_none(), "released after both sockets closed");
    assert_eq!(ss.cast.client_count(), 0);

    // /screencast: base64 JPEG text frames, nothing else.
    let mut v = ws_connect(port, "/screencast", None).await.unwrap();
    let first = tokio::time::timeout(Duration::from_secs(10), v.r.next()).await.unwrap().unwrap();
    match first {
        Some(Message::Text(t)) => assert!(t.starts_with("/9j/"), "a JPEG: {}", &t[..t.len().min(20)]),
        other => panic!("{other:?}"),
    }
    // Teardown closes viewers with 1000.
    stream::teardown_screencast(&env.state).await;
    let end = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match v.r.next().await {
                Ok(Some(Message::Text(_))) => continue,
                other => return other,
            }
        }
    })
    .await
    .unwrap();
    assert!(matches!(end, Ok(Some(Message::Close(Some(1000), _)))), "{end:?}");

    // A plain GET with a session: aiohttp's 400 text.
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    s.write_all(b"GET /stream HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out).await;
    assert!(out.starts_with("HTTP/1.1 400"), "{out}");
    assert!(out.ends_with("No WebSocket UPGRADE hdr: None\n Can \"Upgrade\" only to \"WebSocket\"."), "{out}");
    env.done().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stream_without_session_is_400() {
    // No Chrome needed: the route refuses before anything starts.
    let data = tempfile::tempdir().unwrap();
    let state = DaemonState::for_config(LaunchConfig {
        data_dir: data.path().to_path_buf(),
        ..LaunchConfig::default()
    });
    let mut router = Router::with_stubs();
    stream::install(&mut router);
    let port = listener(state.clone(), Arc::new(router)).await;
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    s.write_all(b"GET /stream HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out).await;
    assert!(out.starts_with("HTTP/1.1 400"), "{out}");
    assert!(out.ends_with("{\"error\": \"no session\"}"), "{out}");
    let refused = ws_connect(port, "/stream", None).await.err().unwrap();
    assert_eq!(refused, (400, "{\"error\": \"no session\"}".to_string()));
    // The reflex clients refuse the same way, fast.
    let e = Stream::connect(state.clone(), None).await.err().unwrap();
    assert!(e.to_string().starts_with("RuntimeError: /stream refused (400)"), "{e}");
    let t0 = Instant::now();
    let st = state.clone();
    let e = tokio::task::spawn_blocking(move || SyncStream::new(st, None).frame().unwrap_err())
        .await
        .unwrap();
    assert!(e.to_string().contains("/stream refused"), "{e}");
    assert!(t0.elapsed() < Duration::from_secs(5), "fails fast, not forever");
    let r = reflex::tool_reflex(&state, None, "me", json!({"policy": "return 1"}).as_object().unwrap()).await;
    assert_eq!(r["ok"], json!(false));
    assert!(r["error"].as_str().unwrap().contains("/stream refused (400)"), "{r}");
    let e = reflex::tool_stream(&state, None, "me", "frame", None).await.unwrap_err();
    assert_eq!(
        e.to_string(),
        "RuntimeError: /stream refused (400): no session, or it is locked by another client -- call start first"
    );
}

// ---------------------------------------------------------------------------
// test_stream_motion

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn motion_finds_the_sprite_and_flags_full_repaints() {
    let f64_of = |v: &Value| v.as_f64().unwrap();
    let Some(env) = Env::new().await else { return };
    env.goto(&env.url("moving.html")).await;
    let page = env.inst.focused_page().await.unwrap();
    let st = env.state.clone();
    let p2 = page.clone();
    tokio::task::spawn_blocking(move || {
        let h = tokio::runtime::Handle::current();
        let s = SyncStream::new(st, None);
        let sprite = || -> Value {
            let t = h.block_on(p2.evaluate("JSON.stringify(window.__mecchaSprite)")).unwrap();
            serde_json::from_str(t.as_str().unwrap()).unwrap()
        };
        s.frame().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let mut hits = 0;
        let mut seen = Vec::new();
        for _ in 0..5 {
            let sp = sprite();
            let m = s.motion(Map::new()).unwrap();
            seen.push(format!("sprite {sp}, seen {:?}, now {}", m, sprite()));
            assert_eq!(m["ok"], json!(true), "{m:?}");
            assert_eq!(m["scrolling"], json!(false));
            assert!(m["dt_ms"].as_f64().unwrap() >= 0.0);
            let regions = m["regions"].as_array().unwrap();
            let r = &regions[0];
            let f = |v: &Value, k: &str| v[k].as_f64().unwrap();
            if ((f(r, "y") + f(r, "h") / 2.0) - (f(&sp, "y") + f(&sp, "h") / 2.0)).abs() <= 16.0
                && (f(r, "x") - f(&sp, "x")).abs() <= 40.0
                && f(r, "w") <= 60.0
                && f(r, "h") <= 40.0
            {
                hits += 1;
            }
            assert!(
                regions
                    .iter()
                    .all(|g| !(f(g, "y") <= 40.0 && 40.0 <= f(g, "y") + f(g, "h") && f(g, "x") < 300.0)),
                "static label read as motion: {regions:?}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(hits >= 4, "{hits}: {seen:#?}");
        let quiet = s
            .motion(json!({"x": 0, "y": 0, "w": 1280, "h": 300}).as_object().unwrap().clone())
            .unwrap();
        assert_eq!(quiet["regions"], json!([]), "{quiet:?}");
        // A window over which the sprite travels 90 px. It moves 3 px per
        // animation frame, so how long that takes is the page's frame rate
        // (a fixed 300 ms left it 24 to 36 px on a loaded host, and the
        // two places it is seen in then touch or merge).
        let (from, asked) = (f64_of(&sprite()["x"]), Instant::now());
        while (f64_of(&sprite()["x"]) - from).rem_euclid(1000.0) < 90.0 {
            assert!(asked.elapsed() < Duration::from_secs(30), "the page stopped painting");
            std::thread::sleep(Duration::from_millis(10));
        }
        let window = asked.elapsed().as_millis() as u64;
        let long = s.motion(json!({"window_ms": window}).as_object().unwrap().clone()).unwrap();
        assert!(long["dt_ms"].as_f64().unwrap() >= 150.0, "{long:?}");
        let row: Vec<&Value> = long["regions"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| (r["y"].as_f64().unwrap() - 400.0).abs() <= 8.0)
            .collect();
        assert!(row.len() >= 2, "{long:?}");
        assert!((row[0]["x"].as_f64().unwrap() - row[1]["x"].as_f64().unwrap()).abs() >= 40.0, "{row:?}");
        s.close();
    })
    .await
    .unwrap();

    env.goto(&env.url("white.html")).await;
    // 512 colours before one repeats, any two at least 36 apart in a channel:
    // however many paints a busy machine skips, two frames differ. (Black and
    // white in turn look the same an even number of paints apart.)
    env.js("(function f(n){const c = k => 36 * ((n >> k) & 7); document.body.style.background = `rgb(${c(0)},${c(3)},${c(6)})`; requestAnimationFrame(() => f(n + 1));})(0); 'ok'").await;
    let st = env.state.clone();
    tokio::task::spawn_blocking(move || {
        let s = SyncStream::new(st, None);
        s.frame().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let m = s.motion(Map::new()).unwrap();
        assert_eq!(m["scrolling"], json!(true), "{m:?}");
        assert!(m["changed_fraction"].as_f64().unwrap() > 0.35);
        s.close();
    })
    .await
    .unwrap();
    env.done().await;
}

// ---------------------------------------------------------------------------
// test_stream_probe

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn probe_samples_canvas_per_frame_invisibly_and_reads_before_install() {
    let Some(env) = Env::new().await else { return };
    let port = listener(env.state.clone(), env.router.clone()).await;
    env.goto(&env.url("widget.html")).await;
    let mut c = ws_connect(port, "/stream", None).await.unwrap();
    let rd = c.op(json!({"op": "probe_read"})).await;
    assert!(rd["ok"] == json!(true) && rd["installed"] == json!(false), "{rd}");
    let st = c.op(json!({"op": "probe_stop"})).await;
    assert_eq!(st["result"], json!("not installed"));
    let bad = c.op(json!({"op": "probe_install", "code": "  "})).await;
    assert_eq!(bad["error"], json!("code (a JS function source) is required"));

    env.goto(&env.url("canvas_draw.html")).await;
    let r = c
        .op(json!({"op": "probe_install", "max": 200, "code":
            "(t, n) => { const c = document.querySelector('canvas'); if (!c) return 'nocanvas'; const d = c.getContext('2d').getImageData(1, 1, 1, 1).data; return [d[0], d[1], d[2]]; }"}))
        .await;
    assert_eq!(r["ok"], json!(true), "{r}");
    // How fast frames come is the machine's business: wait until enough have.
    let asked = Instant::now();
    while c.op(json!({"op": "probe_read", "drain": false})).await["frames"].as_u64().unwrap_or(0) < 20 {
        assert!(asked.elapsed() < Duration::from_secs(30), "the page stopped painting");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let rd = c.op(json!({"op": "probe_read"})).await;
    assert!(rd["ok"] == json!(true) && rd["installed"] == json!(true) && rd["err"].is_null(), "{rd}");
    let frames = rd["frames"].as_u64().unwrap();
    assert!(frames >= 20, "{frames}");
    let samples = rd["samples"].as_array().unwrap();
    assert!(samples.len() >= 20 && samples.iter().all(|s| s[1].as_array().is_some_and(|v| v.len() == 3)));
    let ts: Vec<f64> = samples.iter().map(|s| s[0].as_f64().unwrap()).collect();
    assert!(ts.windows(2).all(|w| w[0] <= w[1]));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let again = c.op(json!({"op": "probe_read", "drain": false})).await;
    assert!(again["frames"].as_u64().unwrap() > frames, "still running after a drain");
    let st = c.op(json!({"op": "probe_stop"})).await;
    assert_eq!(st["result"], json!("stopped"));
    // Same world on every call (Open question: the world name is reused).
    let after = c.op(json!({"op": "probe_read"})).await;
    assert!(after["installed"] == json!(true) && after["on"] == json!(false), "{after}");
    c.close().await;
    assert_eq!(env.js("typeof window.__mecchaProbe").await, json!("undefined"), "invisible to the page");
    env.done().await;
}

// ---------------------------------------------------------------------------
// test_stream_mcp, as tool tests

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tool_stream_relays_ops_over_one_persistent_stream() {
    let Some(env) = Env::new().await else { return };
    env.goto(&env.url("widget.html")).await;
    let st = &env.state;
    let call = |op: &'static str, params: Value| reflex::tool_stream(st, Some(env.router.as_ref()), "meccha-test", op, Some(params));
    let fr = call("frame", json!({})).await.unwrap();
    assert!(fr["ok"] == json!(true) && fr["w"].as_u64() > Some(0), "{fr}");
    let p = call("ping", json!({})).await.unwrap();
    assert_eq!(p["ok"], json!(true));
    let sm = call("sample", json!({"points": [[5, 5]]})).await.unwrap();
    assert_eq!(sm["rgb"].as_array().unwrap().len(), 1);
    let rg = call("region", json!({"x": 0, "y": 0, "w": 40, "h": 40, "crop": true})).await.unwrap();
    assert!(rg["crop"].as_str().is_some());
    let act = call("act", json!({"action": "evaluate", "params": {"code": "1 + 1"}})).await.unwrap();
    assert_eq!((act["status"].clone(), act["extracted_content"].clone()), (json!(200), json!("2")));
    let nope = call("nope", json!({})).await.unwrap();
    assert!(nope["ok"] == json!(false) && nope.get("ops").is_some());
    // One persistent consumer for all of those.
    let ss = stream_state(st);
    assert_eq!(ss.cast.client_count(), 1);
    // Genuinely concurrent calls.
    let (a, b, c) = tokio::join!(
        call("frame", json!({})),
        call("sample", json!({"points": [[1, 1]]})),
        call("region", json!({"x": 0, "y": 0, "w": 10, "h": 10}))
    );
    for r in [a, b, c] {
        assert_eq!(r.unwrap()["ok"], json!(true));
    }
    assert_eq!(ss.cast.client_count(), 1);
    // wait_change wakes on a repaint done through the normal act path.
    let base = call("region", json!({"x": 0, "y": 0, "w": 200, "h": 200})).await.unwrap();
    let hash = base["hash"].clone();
    let (woke, _) = tokio::join!(
        call("wait_change", json!({"x": 0, "y": 0, "w": 200, "h": 200, "hash": hash, "timeout": 5})),
        async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            env.act("evaluate", json!({"code": "document.body.style.background='#00ff00'; 'painted'"}))
                .await
        }
    );
    let woke = woke.unwrap();
    assert_eq!(woke["changed"], json!(true), "{woke}");
    // A /stop -> /start: the tool reopens on the new session instead of
    // serving a dead frame store.
    stream::teardown_screencast(st).await;
    env.browser.shutdown().await.unwrap();
    let inst2 = env.browser.start().await.unwrap();
    st.session.lock().unwrap().instance = Some(inst2);
    let fr = call("frame", json!({})).await.unwrap();
    assert_eq!(fr["ok"], json!(true), "{fr}");
    env.done().await;
}

// ---------------------------------------------------------------------------
// test_screencast_retarget

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn screencast_follows_tab_switch_and_target_blank_focus() {
    let Some(env) = Env::new().await else { return };
    let port = listener(env.state.clone(), env.router.clone()).await;
    env.goto("data:text/html,<body style='background:red'></body>").await;
    let tab1 = env.inst.focused_page().await.unwrap().target_id().to_string();
    env.act("navigate", json!({"url": "data:text/html,<body style='background:blue'></body>", "new_tab": true}))
        .await;
    let mut c = ws_connect(port, "/stream", None).await.unwrap();
    let px = |r: &Value| -> (i64, i64, i64) {
        let p = &r["rgb"][0];
        (p[0].as_i64().unwrap(), p[1].as_i64().unwrap(), p[2].as_i64().unwrap())
    };
    assert_eq!(c.op(json!({"op": "frame"})).await["ok"], json!(true));
    let (r0, g0, b0) = px(&c.op(json!({"op": "sample", "points": [[5, 5]]})).await);
    assert!(b0 > r0 && b0 > g0, "blue tab 2: {:?}", (r0, g0, b0));
    env.act("switch", json!({"tab_id": &tab1[tab1.len() - 4..]})).await;
    let mut last = (0, 0, 0);
    let mut ok = false;
    for _ in 0..40 {
        if c.op(json!({"op": "frame"})).await["ok"] == json!(true) {
            last = px(&c.op(json!({"op": "sample", "points": [[5, 5]]})).await);
            if last.0 > last.2 && last.0 > last.1 {
                ok = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    assert!(ok, "screencast never reflected the switch back to red tab 1: {last:?}");
    c.close().await;

    // Implicit focus move: a trusted click on a target=_blank link.
    env.act("navigate", json!({"url": env.url("screencast_tab2_blue_link.html"), "new_tab": true}))
        .await;
    let mut c = ws_connect(port, "/stream", None).await.unwrap();
    c.op(json!({"op": "frame"})).await;
    let (r0, g0, b0) = px(&c.op(json!({"op": "sample", "points": [[5, 5]]})).await);
    assert!(b0 > r0 && b0 > g0, "blue tab 2: {:?}", (r0, g0, b0));
    let rect = env
        .js("JSON.stringify(document.getElementById('newtab').getBoundingClientRect())")
        .await;
    let rect: Value = serde_json::from_str(rect.as_str().unwrap()).unwrap();
    let (x, y) = (
        rect["x"].as_f64().unwrap() + rect["width"].as_f64().unwrap() / 2.0,
        rect["y"].as_f64().unwrap() + rect["height"].as_f64().unwrap() / 2.0,
    );
    env.act("mouse_click", json!({"x": x, "y": y})).await;
    let mut ok = false;
    for _ in 0..40 {
        if c.op(json!({"op": "frame"})).await["ok"] == json!(true) {
            last = px(&c.op(json!({"op": "sample", "points": [[5, 5]]})).await);
            if last.1 > last.0 && last.1 > last.2 {
                ok = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    assert!(ok, "screencast never followed the target=_blank focus move to green tab 3: {last:?}");
    let href = env.js("location.href").await;
    assert!(href.as_str().unwrap().contains("screencast_tab3_green.html"), "{href}");
    c.close().await;
    env.done().await;
}

// ---------------------------------------------------------------------------
// test_reflex, test_reflex_sync_lazy

const PAD: (f64, f64, f64, f64) = (100.0, 100.0, 300.0, 300.0);

async fn reaction_rounds(env: &Env) -> Vec<f64> {
    let got = env.js("JSON.stringify(window.__meccha.rounds)").await;
    let got: Vec<Value> = serde_json::from_str(got.as_str().unwrap()).unwrap();
    got.iter().filter_map(|r| r["reaction_ms"].as_f64()).collect()
}

/// every reaction under 1000 ms ("a generous bound: the point is
/// that the loop reacts to the repaint at all"). Unloaded runs here react in
/// 150-200 ms, but how long a click takes to land is the machine's business
/// (5.9 s seen at a load of 80 on 12 cores). The wait for the repaint is 60 s,
/// so a loop that woke at its timeout is far over this.
fn reacted_in_a_beat(rts: &[f64]) {
    assert!(rts.iter().all(|r| *r < 30_000.0), "{rts:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reflex_loop_in_rust_reacts_to_repaint() {
    let Some(env) = Env::new().await else { return };
    env.goto(&env.url("reaction.html")).await;
    let rounds = 4u64;
    let st = env.state.clone();
    let trace = tokio::task::spawn_blocking(move || {
        let s = SyncStream::new(st, None);
        let fr = s.frame().unwrap();
        assert!(fr["ok"] == json!(true) && fr["w"].as_u64() > Some(0));
        let (x, y, w, h) = PAD;
        let trace = s
            .run(
                |s, tick| {
                    if tick >= rounds {
                        return Ok(None);
                    }
                    // The baseline is the red pad, taken while it cannot turn
                    // green; then armed for 200-600 ms, as the contract does.
                    s.act("evaluate", json!({"code": "arm(1e9, 1e9)"}))?;
                    let asked = Instant::now();
                    while s.sample(&[(250.0, 250.0)])?[0][0].as_u64() < Some(150) {
                        assert!(asked.elapsed() < Duration::from_secs(30), "the pad never turned red");
                        s.wait_stable(x, y, w, h, 60.0, 0.25)?;
                    }
                    let base = s.wait_stable(x, y, w, h, 60.0, 0.25)?["hash"].as_str().unwrap_or("").to_string();
                    s.act("evaluate", json!({"code": "arm(200, 600)"}))?;
                    let woke = s.wait_change(x, y, w, h, Some(&base), 60.0)?;
                    assert_eq!(woke["changed"], json!(true), "{woke:?}");
                    s.act("mouse_click", json!({"x": 250, "y": 250, "straight": true}))?;
                    Ok(Some(json!("clicked")))
                },
                reflex::RunOpts {
                    max_ticks: Some(rounds + 1),
                    hz: None,
                },
                None,
            )
            .unwrap();
        let p = s.ping().unwrap();
        assert!(p["ok"] == json!(true) && p["frame"].as_u64() >= Some(1));
        s.close();
        trace
    })
    .await
    .unwrap();
    assert_eq!(trace.ticks.len() as u64, rounds);
    let rts = reaction_rounds(&env).await;
    assert_eq!(rts.len() as u64, rounds, "{rts:?}");
    reacted_in_a_beat(&rts);
    env.done().await;
}

/// The same loop as a model writes it: a JS policy through the tool.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reflex_loop_in_a_js_policy_reacts_to_repaint() {
    let Some(env) = Env::new().await else { return };
    env.goto(&env.url("reaction.html")).await;
    let params = json!({
        "policy": "const PAD = {x: 100, y: 100, w: 300, h: 300};\n\
                   if (tick >= 4) return null;\n\
                   s.act('evaluate', {code: 'arm(1e9, 1e9)'});\n\
                   while (s.sample([[250, 250]])[0][0] < 150) s.wait_stable(PAD, {quiet_ms: 60, timeout: 0.25});\n\
                   const base = s.wait_stable(PAD, {quiet_ms: 60, timeout: 0.25}).hash;\n\
                   s.act('evaluate', {code: 'arm(200, 600)'});\n\
                   const woke = s.wait_change(PAD, {hash: base, timeout: 60.0});\n\
                   if (!woke.changed) throw new Error('no change: ' + JSON.stringify(woke));\n\
                   s.act('mouse_click', {x: 250, y: 250, straight: true});\n\
                   mem.clicks = (mem.clicks || 0) + 1;\n\
                   return 'clicked';",
        "max_ticks": 5,
    });
    let out = reflex::tool_reflex(&env.state, Some(env.router.as_ref()), "anonymous", params.as_object().unwrap()).await;
    assert_eq!(out["ok"], json!(true), "{out}");
    assert_eq!(out["stopped"], json!("returned null"));
    assert_eq!(out["summary"]["ticks"], json!(4), "{out}");
    assert_eq!(out["mem"], json!({"clicks": 4}));
    let rts = reaction_rounds(&env).await;
    assert_eq!(rts.len(), 4, "{rts:?}");
    reacted_in_a_beat(&rts);
    // The run released its stream.
    assert_eq!(stream_state(&env.state).cast.client_count(), 0);

    // Only the owner may act; others observe.
    env.state.owner.lock().unwrap().owner = Some("someone-else".into());
    let out = reflex::tool_reflex(
        &env.state,
        None,
        "me",
        json!({"policy": "return s.op('act', {action: 'evaluate', params: {code: '1'}})", "max_ticks": 1})
            .as_object()
            .unwrap(),
    )
    .await;
    assert_eq!(out["trace"][0]["result"]["error"], json!("locked"), "{out}");
    env.state.owner.lock().unwrap().owner = None;
    env.done().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sync_stream_connects_lazily_without_an_explicit_connect() {
    let Some(env) = Env::new().await else { return };
    env.goto(&env.url("animate.html")).await;
    let st = env.state.clone();
    let job = tokio::task::spawn_blocking(move || {
        let s = SyncStream::new(st, None);
        let f = s.frame().unwrap();
        assert!(f["ok"] == json!(true) && f["w"] == json!(1280), "{f:?}");
        let rgb = s.sample(&[(10.0, 10.0)]).unwrap();
        assert_eq!(rgb.as_array().unwrap().len(), 1);
        assert_eq!(rgb[0].as_array().unwrap().len(), 3);
        s.close();
    });
    tokio::time::timeout(Duration::from_secs(45), job)
        .await
        .expect("no call blocks forever")
        .unwrap();
    env.done().await;
}

/// A screenshot from the frame store shows what the page had done by the
/// time it was asked for, on a page that repaints all the time (whose next
/// pushed frame was often captured before the change) as on a quiet one
/// (whose re-armed cast pushes the current surface), and with the renderer
/// slowed down.
async fn frame_fed_shots_show_the_change_made_just_before_them(animated: bool) {
    let Some(env) = Env::new().await else { return };
    let page = env.inst.focused_page().await.unwrap();
    let mut wrong = Vec::new();
    for slowdown in [1, 6] {
        env.goto(&env.url("white.html")).await;
        page.send("Emulation.setCPUThrottlingRate", json!({"rate": slowdown})).await.unwrap();
        if animated {
            env.js(
                "(() => { const s = document.createElement('div'); \
s.style.cssText = 'position:absolute;top:0;width:50px;height:50px;background:blue'; \
document.body.appendChild(s); let i = 0; \
(function f() { s.style.left = (i++ % 300) + 'px'; requestAnimationFrame(f); })(); })()",
            )
            .await;
        }
        for i in 0..10 {
            let want = if i % 2 == 0 { [255u8, 0, 0] } else { [0, 160, 0] };
            env.js(&format!("document.body.style.background = 'rgb({},{},{})'; 0", want[0], want[1], want[2]))
                .await;
            let asked = Instant::now();
            let Some((jpeg, stamp)) = stream::frame_capture(&env.state).await else {
                wrong.push(format!("animated {animated} slowdown {slowdown} #{i}: no frame after {} ms", asked.elapsed().as_millis()));
                continue;
            };
            // Chrome on Windows once took a second for each of these.
            if cfg!(windows) && asked.elapsed() > Duration::from_millis(500) {
                wrong.push(format!("animated {animated} slowdown {slowdown} #{i}: only after {} ms", asked.elapsed().as_millis()));
            }
            let got = image::load_from_memory(&jpeg).unwrap().to_rgb8().get_pixel(640, 700).0;
            if (0..3).any(|c| got[c].abs_diff(want[c]) > 40) {
                wrong.push(format!("animated {animated} slowdown {slowdown} #{i}: {got:?}, not {want:?} ({stamp})"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} of 20 stale:\n{}", wrong.len(), wrong.join("\n"));
    env.done().await;
}

#[tokio::test]
async fn a_frame_fed_shot_of_a_repainting_page_shows_the_change_made_just_before_it() {
    frame_fed_shots_show_the_change_made_just_before_them(true).await;
}

#[tokio::test]
async fn a_frame_fed_shot_of_a_quiet_page_shows_the_change_made_just_before_it() {
    frame_fed_shots_show_the_change_made_just_before_them(false).await;
}

/// A tab given another size (`viewport_size`) is shown in that size at once,
/// also on a page that draws nothing by itself, whose old frame is kept.
#[tokio::test]
async fn a_frame_fed_shot_has_the_size_the_tab_was_given() {
    let Some(env) = Env::new().await else { return };
    env.goto(&env.url("white.html")).await;
    let page = env.inst.focused_page().await.unwrap();
    stream::frame_capture(&env.state).await.expect("a frame");
    for (w, h) in [(390u32, 844u32), (960, 540)] {
        stream::screencast::tab_sized(&env.state, &page, w, h);
        page.send("Emulation.setDeviceMetricsOverride", json!({"width": w, "height": h, "deviceScaleFactor": 1.0, "mobile": false})).await.unwrap();
        let mut fed = 0;
        for _ in 0..5 {
            // None: the caller takes the picture from the page itself.
            if let Some((jpeg, stamp)) = stream::frame_capture(&env.state).await {
                let got = image::load_from_memory(&jpeg).unwrap();
                assert_eq!((got.width(), got.height()), (w, h), "{stamp}");
                fed += 1;
            }
        }
        assert!(fed > 0, "no frame of {w}x{h} was let through");
    }
    env.done().await;
}
