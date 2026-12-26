//! Raw input against real headless Chromium and local fixture servers
//! (fixtures under tests/fixtures/browser). Each suite
//! drives the registry actions exactly as the control package's /act would: an
//! `ActionCtx`, the action's `run`, and the result text.
//!
//! Every suite skips (passes with a printed reason) when no Chrome is found.
//! Suites run one at a time (a shared lock): the timing-sensitive checks
//! (frame pollers, pacing) are meaningless on a machine running several
//! Chromes at once. Nothing here talks to anything but 127.0.0.1.

use crate::chrome;
use futures_util::future::BoxFuture;
use meccha_browser::input::{self, actions::input_actions};
use meccha_browser::traits::{FakeFrames, FakeIndex};
use meccha_browser::{
    ActDispatch, Action, ActionCtx, ActionError, ActionResult, Browser, BrowserInstance, DaemonState, EnhancedNode,
    FrameSource, IndexSource, LaunchConfig, Page, SyntheticEntry,
};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;


fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/browser")
}

/// A static server over the fixtures: any Host, query strings ignored,
/// one task per connection.
async fn fixture_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { return };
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
                let path = path.split('?').next().unwrap_or("/").trim_start_matches('/').to_string();
                let file = fixtures_dir().join(&path);
                let ok = !path.is_empty() && !path.contains("..") && file.is_file();
                let (status, ctype, body) = if ok {
                    let ctype = match file.extension().and_then(|e| e.to_str()) {
                        Some("html") => "text/html; charset=utf-8",
                        Some("png") => "image/png",
                        Some("json") => "application/json",
                        _ => "application/octet-stream",
                    };
                    ("200 OK", ctype, std::fs::read(&file).unwrap_or_default())
                } else {
                    ("404 Not Found", "text/plain", b"nope".to_vec())
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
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

// ---------------------------------------------------------------------------
// Test doubles for the other work packages

/// The control package's `_dispatch_single` for batch steps: run the named contract action with
/// the same context and wrap it the way the registry + daemon do.
struct RigDispatch {
    ctx: Mutex<Option<ActionCtx>>,
    actions: Vec<Arc<dyn Action>>,
}

impl ActDispatch for RigDispatch {
    fn dispatch_single(&self, name: &str, params: Value, timeout: Option<f64>) -> BoxFuture<'_, (u16, Value)> {
        let name = name.to_string();
        Box::pin(async move {
            let Some(action) = self.actions.iter().find(|a| a.name() == name).cloned() else {
                return (400, json!({"ok": false, "error": format!("unknown action {name}")}));
            };
            let ctx = self.ctx.lock().unwrap().clone().expect("rig dispatch context");
            let params = params.as_object().cloned().unwrap_or_default();
            let t = Duration::from_secs_f64(timeout.unwrap_or(60.0));
            match tokio::time::timeout(t, action.run(&ctx, params)).await {
                Err(_) => (504, json!({"ok": false, "error": format!("action {name} timed out after {}s", t.as_secs_f64())})),
                Ok(Ok(r)) => {
                    let mut body = Map::new();
                    body.insert("ok".into(), json!(true));
                    for (k, v) in r.result_dict() {
                        body.insert(k, v);
                    }
                    (200, Value::Object(body))
                }
                Ok(Err(e)) => (
                    500,
                    json!({"ok": false, "error": format!("RuntimeError: Error executing action {name}: {}", e.message)}),
                ),
            }
        })
    }
}

/// One element of the test index, found by id.
#[derive(Clone)]
struct Found {
    node: EnhancedNode,
}

struct Rig {
    data: tempfile::TempDir,
    browser: Arc<Browser>,
    state: Arc<DaemonState>,
    inst: Arc<BrowserInstance>,
    page: Page,
    base: String,
    xorigin: String,
    port: u16,
    index: Mutex<Arc<dyn IndexSource>>,
    frames: Mutex<Option<Arc<dyn FrameSource>>>,
    actions: Vec<Arc<dyn Action>>,
    dispatch: Arc<RigDispatch>,
}

impl Rig {
    async fn start() -> Option<Rig> {
        let chrome = chrome()?;
        let data = tempfile::tempdir().unwrap();
        let port = fixture_server().await;
        let xport = fixture_server().await;
        let mut cfg = LaunchConfig {
            chrome_path: Some(chrome),
            headless: Some(true),
            data_dir: data.path().join("daemon"),
            extensions: false,
            ..LaunchConfig::default()
        };
        cfg.extra_args
            .push("--host-resolver-rules=MAP oopif-a.test 127.0.0.1, MAP oopif-b.test 127.0.0.1".into());
        let browser = Browser::new(cfg);
        let inst = browser.start().await.expect("launch chrome");
        let page = browser.first_page().await.expect("first page");
        let state = DaemonState::new(browser.clone());
        state.session.lock().unwrap().instance = Some(inst.clone());
        // The control package's /start installs the dialog handler right after launch.
        input::install_dialog_handler(&state, &inst);
        let actions = input_actions();
        let dispatch = Arc::new(RigDispatch {
            ctx: Mutex::new(None),
            actions: actions.clone(),
        });
        let rig = Rig {
            data,
            browser,
            state,
            inst,
            page,
            base: format!("http://127.0.0.1:{port}"),
            xorigin: format!("http://127.0.0.1:{xport}"),
            port,
            index: Mutex::new(Arc::new(FakeIndex::default())),
            frames: Mutex::new(None),
            actions,
            dispatch,
        };
        *rig.dispatch.ctx.lock().unwrap() = Some(rig.ctx_with(None));
        Some(rig)
    }

    fn fs_dir(&self) -> PathBuf {
        self.data.path().join("fs")
    }

    fn ctx_with(&self, dispatch: Option<Arc<dyn ActDispatch>>) -> ActionCtx {
        ActionCtx {
            instance: self.inst.clone(),
            page: self.page.clone(),
            state: self.state.clone(),
            index: self.index.lock().unwrap().clone(),
            frames: self.frames.lock().unwrap().clone(),
            dispatch,
            available_file_paths: vec![],
            file_system_dir: self.fs_dir(),
        }
    }

    fn ctx(&self) -> ActionCtx {
        *self.dispatch.ctx.lock().unwrap() = Some(self.ctx_with(None));
        self.ctx_with(Some(self.dispatch.clone()))
    }

    fn action(&self, name: &str) -> Arc<dyn Action> {
        self.actions.iter().find(|a| a.name() == name).cloned().expect(name)
    }

    async fn act_full(&self, name: &str, params: Value) -> Result<ActionResult, ActionError> {
        let ctx = self.ctx();
        self.action(name)
            .run(&ctx, params.as_object().cloned().unwrap_or_default())
            .await
    }

    async fn act(&self, name: &str, params: Value) -> Result<String, ActionError> {
        self.act_full(name, params)
            .await
            .map(|r| r.extracted_content.unwrap_or_default())
    }

    async fn act_json(&self, name: &str, params: Value) -> Value {
        let out = self.act(name, params).await.unwrap_or_else(|e| panic!("{name}: {e}"));
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("{name} result is not JSON ({e}): {out}"))
    }

    async fn goto(&self, url: &str) {
        self.page.navigate(url).await.unwrap_or_else(|e| panic!("navigate {url}: {e}"));
        *self.index.lock().unwrap() = Arc::new(FakeIndex::default());
    }

    async fn fixture(&self, name: &str) {
        self.goto(&format!("{}/{name}", self.base)).await;
    }

    async fn js(&self, expr: &str) -> Value {
        self.page.evaluate(expr).await.unwrap_or_else(|e| panic!("js {expr}: {e}"))
    }

    async fn js_json(&self, expr: &str) -> Value {
        let s = self.js(expr).await;
        serde_json::from_str(s.as_str().unwrap_or("null")).unwrap()
    }

    /// `/js {frame_id}`: an isolated world in the frame (DOM shared).
    async fn frame_js(&self, frame_id: &str, expr: &str) -> Value {
        let cdp = self.page.cdp();
        let (sid, ctx) = input::frame_world(cdp, &self.inst, self.page.session_id(), &json!(frame_id), "frames-test")
            .await
            .unwrap_or_else(|e| panic!("frame world {frame_id}: {e}"));
        let r = cdp
            .send(
                "Runtime.evaluate",
                json!({"expression": expr, "contextId": ctx, "returnByValue": true}),
                Some(&sid),
            )
            .await
            .unwrap();
        r.pointer("/result/value").cloned().unwrap_or(Value::Null)
    }

    /// GET /frames's `frame_id` for a frame by exact URL (same-process frames
    /// from the frame tree, OOPIFs from the target list), polled for 15 s.
    async fn frame_id_for(&self, url: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let tree = self.page.frame_tree().await.unwrap();
            fn walk(n: &Value, url: &str) -> Option<String> {
                if n.pointer("/frame/url").and_then(Value::as_str) == Some(url) {
                    return n.pointer("/frame/id").and_then(Value::as_str).map(str::to_string);
                }
                n.get("childFrames")?.as_array()?.iter().find_map(|c| walk(c, url))
            }
            if let Some(id) = walk(&tree, url) {
                return id;
            }
            if let Some(t) = self.inst.targets().into_iter().find(|t| t.kind == "iframe" && t.url == url) {
                if t.session_id.is_some() {
                    return t.target_id;
                }
            }
            assert!(Instant::now() < deadline, "frame {url} never appeared");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// A stand-in for /state's index: the elements with these ids, in
    /// order, as indices 1..=n (main document with shadow roots and
    /// same-process frames pierced, then every OOPIF on its own session).
    async fn index_ids(&self, ids: &[&str]) -> Vec<i64> {
        let mut found: Vec<(String, Found)> = Vec::new();
        let main = self
            .page
            .cdp()
            .send("DOM.getDocument", json!({"depth": -1, "pierce": true}), Some(self.page.session_id()))
            .await
            .unwrap();
        collect(&main["root"], None, None, &mut found);
        for t in self.inst.targets() {
            if t.kind != "iframe" {
                continue;
            }
            let Some(sid) = t.session_id.clone() else { continue };
            if let Ok(doc) = self
                .page
                .cdp()
                .send("DOM.getDocument", json!({"depth": -1, "pierce": true}), Some(&sid))
                .await
            {
                collect(&doc["root"], Some(&t.target_id), Some(&sid), &mut found);
            }
        }
        let mut idx = FakeIndex::default();
        let mut out = Vec::new();
        for (i, id) in ids.iter().enumerate() {
            let f = found
                .iter()
                .find(|(fid, _)| fid == id)
                .unwrap_or_else(|| panic!("no element #{id} in the DOM"));
            idx.engine.insert(i as u64 + 1, f.1.node.clone());
            out.push(i as i64 + 1);
        }
        *self.index.lock().unwrap() = Arc::new(idx);
        out
    }

    fn set_synthetic(&self, entries: Vec<(u64, SyntheticEntry)>) {
        let mut idx = FakeIndex::default();
        for (k, v) in entries {
            idx.synthetic.insert(k, v);
        }
        *self.index.lock().unwrap() = Arc::new(idx);
    }

    async fn shutdown(self) {
        let _ = self.browser.shutdown().await;
    }
}

fn collect(node: &Value, target: Option<&str>, sid: Option<&str>, out: &mut Vec<(String, Found)>) {
    let attrs: Vec<(String, String)> = node
        .get("attributes")
        .and_then(Value::as_array)
        .map(|a| {
            a.chunks(2)
                .map(|kv| {
                    (
                        kv[0].as_str().unwrap_or("").to_string(),
                        kv.get(1).and_then(Value::as_str).unwrap_or("").to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    if let Some((_, id)) = attrs.iter().find(|(k, _)| k == "id") {
        let node = EnhancedNode {
            node_id: node["nodeId"].as_i64().unwrap_or(0),
            backend_node_id: node["backendNodeId"].as_i64().unwrap_or(0),
            node_type: node["nodeType"].as_i64().unwrap_or(1),
            tag: node["nodeName"].as_str().unwrap_or("").to_lowercase(),
            attributes: attrs.clone(),
            frame_id: node.get("frameId").and_then(Value::as_str).map(str::to_string),
            target_id: target.map(str::to_string),
            session_id: sid.map(str::to_string),
            ..Default::default()
        };
        out.push((id.clone(), Found { node }));
    }
    for key in ["children", "shadowRoots"] {
        for c in node.get(key).and_then(Value::as_array).into_iter().flatten() {
            collect(c, target, sid, out);
        }
    }
    if let Some(doc) = node.get("contentDocument") {
        collect(doc, target, sid, out);
    }
}

fn events(v: &Value, target: Option<&str>) -> Vec<Value> {
    v.as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|e| target.is_none_or(|t| e["target"] == t))
        .collect()
}

fn of_type<'a>(evs: &'a [Value], t: &str) -> Vec<&'a Value> {
    evs.iter().filter(|e| e["type"] == t).collect()
}

async fn wait_until<F, Fut>(timeout: Duration, mut f: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + timeout;
    loop {
        if f().await {
            return true;
        }
        if Instant::now() > deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A progress line, so a hung step is visible in the test output.
fn step(name: &str) {
    static T0: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
    eprintln!("[input {:>7.2}s] {name}", T0.elapsed().as_secs_f64());
}

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}"))
}

// ---------------------------------------------------------------------------
// Mouse, bounds, touch, modifiers, native drag

/// Mirrors test_element_bounds, test_mouse_hold, test_mouse_modifiers,
/// test_drag_native, test_universal_gaps (touch, F-keys, key errors) and
/// the stealth-timer accounting; settles open item 2.
#[tokio::test]
async fn mouse_bounds_touch_and_modifiers() {
    let Some(rig) = Rig::start().await else { return };
    rig.fixture("widget.html").await;
    assert!(
        wait_until(Duration::from_secs(10), || async { rig.js("!!window.__mecchaShadowReady").await == json!(true) }).await,
        "shadow iframe never became ready"
    );

    // -- viewport_size

    step("viewport_size");
    let vp = rig.act("viewport_size", json!({})).await.unwrap();
    // layoutViewport.clientWidth/Height: the viewport minus any scrollbar.
    let (cw, ch) = (
        rig.js("document.documentElement.clientWidth").await,
        rig.js("document.documentElement.clientHeight").await,
    );
    assert_eq!(vp, format!("viewport {cw}x{ch}"));
    // With a size it sets it, for this tab; one side alone keeps the other.
    let set = rig.act("viewport_size", json!({"width": 390, "height": 844})).await.unwrap();
    assert_eq!(set, format!("viewport 390x844, set for this tab (it was {cw}x{ch})"));
    assert_eq!(rig.js("[innerWidth, innerHeight, matchMedia('(max-width: 500px)').matches].join()").await, json!("390,844,true"));
    assert!(rig.act("viewport_size", json!({"width": 960})).await.unwrap().starts_with("viewport 960x"));
    assert_eq!(rig.js("innerWidth").await, json!(960));
    assert!(rig.act("viewport_size", json!({"width": 0, "height": 5})).await.unwrap_err().to_string().contains("1 or more"));
    // As a phone: touch, and a page that says nothing of phones laid out
    // wide and shrunk. A size without it is a computer again.
    let device = "[matchMedia('(pointer: coarse)').matches, matchMedia('(hover: hover)').matches, navigator.maxTouchPoints].join()";
    let computer = rig.js(device).await;
    let set = rig.act("viewport_size", json!({"phone": true})).await.unwrap();
    assert!(set.starts_with("viewport 390x844 as a phone"), "{set}");
    assert_eq!(rig.js(device).await, json!("true,false,5"));
    let tagged = rig.js("!!document.querySelector('meta[name=viewport]')").await == json!(true);
    assert_eq!(set.contains("% of its size"), !tagged, "{set}");
    rig.act("viewport_size", json!({"width": 1280, "height": 800})).await.unwrap();
    // Whatever pointer this machine has.
    let mice = |said: Value| said.as_str().unwrap().rsplit_once(',').unwrap().0.to_string();
    assert_eq!(mice(rig.js(device).await), mice(computer));
    assert_eq!(rig.act("viewport_size", json!({})).await.unwrap(), vp);

    // -- element_bounds (test_element_bounds)

    step("element_bounds");
    let ix = rig.index_ids(&["plain-btn", "shadow-btn", "offscreen-btn"]).await;
    let b = rig.act_json("element_bounds", json!({"index": ix[0]})).await;
    let rect = rig.js_json("JSON.stringify(document.getElementById('plain-btn').getBoundingClientRect())").await;
    assert!((f(&b["cx"]) - (f(&rect["left"]) + f(&rect["width"]) / 2.0)).abs() <= 3.0, "{b} vs {rect}");
    assert!((f(&b["cy"]) - (f(&rect["top"]) + f(&rect["height"]) / 2.0)).abs() <= 3.0);
    assert!((f(&b["w"]) - f(&rect["width"])).abs() <= 3.0 && (f(&b["h"]) - f(&rect["height"])).abs() <= 3.0);
    let keys: Vec<&String> = b.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["x", "y", "w", "h", "cx", "cy", "frame_target_id", "frame_id"]);
    // Open item 2: CDP box-model numbers keep their JSON type. Print the
    // exact element_bounds text for the record.
    let raw = rig.act("element_bounds", json!({"index": ix[0]})).await.unwrap();
    eprintln!("OPEN ITEM 2: element_bounds text = {raw}");
    let backend = rig.index.lock().unwrap().engine_node(1).unwrap().backend_node_id;
    let model = rig
        .page
        .cdp()
        .send("DOM.getBoxModel", json!({"backendNodeId": backend}), Some(rig.page.session_id()))
        .await
        .unwrap();
    eprintln!("OPEN ITEM 2: getBoxModel border = {}", model["model"]["border"]);
    assert!(b["cx"].is_f64(), "cx is always x + w / 2, a float");

    let b = rig.act_json("element_bounds", json!({"index": ix[1]})).await;
    let exp = rig
        .js_json(
            "(() => { const fr = window.__mecchaShadowIframe.getBoundingClientRect(); \
             const br = window.__mecchaShadowIframe.contentDocument.getElementById('shadow-btn').getBoundingClientRect(); \
             return JSON.stringify({left: fr.left + br.left, top: fr.top + br.top, width: br.width, height: br.height}); })()",
        )
        .await;
    assert!((f(&b["cx"]) - (f(&exp["left"]) + f(&exp["width"]) / 2.0)).abs() <= 4.0, "{b} vs {exp}");
    assert!((f(&b["cy"]) - (f(&exp["top"]) + f(&exp["height"]) / 2.0)).abs() <= 4.0);

    let b = rig.act_json("element_bounds", json!({"index": ix[2]})).await;
    let vh = f(&rig.js("innerHeight").await);
    assert!(f(&b["cy"]) >= 0.0 && f(&b["cy"]) <= vh, "{b}");
    let rect = rig.js_json("JSON.stringify(document.getElementById('offscreen-btn').getBoundingClientRect())").await;
    assert!((f(&b["cy"]) - (f(&rect["top"]) + f(&rect["height"]) / 2.0)).abs() <= 4.0);

    // click on the off-screen element registers (test_click_index_registers_on_offscreen_element)
    rig.js("window.__meccha.length = 0").await;
    let out = rig.act("mouse_click", json!({"index": ix[2]})).await.unwrap();
    assert!(out.starts_with("mouse left click x1 at ("), "{out}");
    let evs = rig.js_json("JSON.stringify(window.__meccha)").await;
    assert!(events(&evs, Some("offscreen")).iter().any(|e| e["type"] == "mousedown" && e["isTrusted"] == true), "{evs}");

    // Stale and both-target errors.
    let e = rig.act("element_bounds", json!({"index": 99999})).await.unwrap_err();
    assert_eq!(
        e.to_string(),
        "ValueError: stale index 99999: not in the current selector map. Call /state to refresh the index, then retry."
    );
    let e = rig.act("mouse_click", json!({"index": 1, "frame_id": "f", "selector": "#x"})).await.unwrap_err();
    assert!(e.message.contains("not both"), "{e}");
    let e = rig.act("mouse_click", json!({})).await.unwrap_err();
    assert_eq!(e.message, "this action needs an element \"index\" or explicit \"x\" and \"y\" coordinates");
    let e = rig.act("mouse_click", json!({"x": 5, "y": 5, "button": "Left"})).await.unwrap_err();
    assert_eq!(e.to_string(), "KeyError: 'Left'");

    // -- mouse_hold (test_mouse_hold), 1 s holds to keep the suite short

    step("mouse_hold");
    rig.js("window.__meccha.length = 0").await;
    let ix = rig.index_ids(&["plain-btn", "shadow-btn"]).await;
    let acc = input::reset_stealth_timer();
    let r = acc
        .scope(rig.act_json("mouse_hold", json!({"index": ix[0], "seconds": 1})))
        .await;
    assert!(f(&r["held"]) >= 0.95, "{r}");
    assert!(acc.seconds() >= 0.95, "mouse_hold's measured hold is stealth time: {}", acc.seconds());
    let evs = events(&rig.js_json("JSON.stringify(window.__meccha)").await, Some("plain"));
    let (downs, ups) = (of_type(&evs, "mousedown"), of_type(&evs, "mouseup"));
    assert!(downs.len() == 1 && ups.len() == 1, "{evs:?}");
    assert!(downs[0]["isTrusted"] == true && ups[0]["isTrusted"] == true);
    assert!(f(&ups[0]["timeStamp"]) - f(&downs[0]["timeStamp"]) >= 950.0);
    let rect = rig.js_json("JSON.stringify(document.getElementById('plain-btn').getBoundingClientRect())").await;
    for e in [downs[0], ups[0]] {
        assert!(f(&rect["left"]) <= f(&e["clientX"]) && f(&e["clientX"]) <= f(&rect["right"]), "{e}");
        assert!(f(&rect["top"]) <= f(&e["clientY"]) && f(&e["clientY"]) <= f(&rect["bottom"]), "{e}");
    }
    let keys: Vec<String> = r.as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys, ["held", "x", "y", "button"]);

    rig.js("window.__meccha.length = 0").await;
    let (cx, cy) = (
        (f(&rect["left"]) + f(&rect["width"]) / 2.0) as i64,
        (f(&rect["top"]) + f(&rect["height"]) / 2.0) as i64,
    );
    let r = rig.act_json("mouse_hold", json!({"x": cx, "y": cy, "seconds": 0.5})).await;
    assert!(f(&r["held"]) >= 0.45 && r["x"] == json!(cx), "{r}");
    let evs = events(&rig.js_json("JSON.stringify(window.__meccha)").await, Some("plain"));
    assert!(of_type(&evs, "mousedown").len() == 1 && of_type(&evs, "mouseup").len() == 1, "{evs:?}");

    rig.js("window.__meccha.length = 0").await;
    let r = rig.act_json("mouse_hold", json!({"index": ix[1], "seconds": 1})).await;
    assert!(f(&r["held"]) >= 0.95);
    let evs = events(&rig.js_json("JSON.stringify(window.__meccha)").await, Some("shadow"));
    let (downs, ups) = (of_type(&evs, "mousedown"), of_type(&evs, "mouseup"));
    assert!(downs.len() == 1 && ups.len() == 1, "pierces closed shadow root + iframe: {evs:?}");
    assert!(downs[0]["isTrusted"] == true);

    // -- stealth accounting: a curved move reports its ticks, straight none.

    step("stealth accounting: a curved move reports its ticks, straight none.");
    rig.act("mouse_move", json!({"x": 40, "y": 40, "straight": true})).await.unwrap();
    let acc = input::reset_stealth_timer();
    let out = acc.scope(rig.act("mouse_move", json!({"x": 700, "y": 500}))).await.unwrap();
    assert_eq!(out, "mouseMoved to (700,500)");
    assert!(acc.seconds() > 0.02, "WindMouse ticks are stealth time: {}", acc.seconds());
    let acc = input::reset_stealth_timer();
    acc.scope(rig.act("mouse_move", json!({"x": 40, "y": 40, "straight": true}))).await.unwrap();
    assert_eq!(acc.seconds(), 0.0);

    // -- modifiers (test_mouse_modifiers)

    step("modifiers");
    rig.fixture("modifiers.html").await;
    let ix = rig.index_ids(&["target"]).await;
    rig.act("mouse_click", json!({"index": ix[0]})).await.unwrap();
    let clicks = of_type(&rig.js_json("JSON.stringify(window.__meccha)").await.as_array().cloned().unwrap(), "click")
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();
    assert!(!clicks.is_empty());
    assert!(clicks.last().unwrap()["shiftKey"] == false && clicks.last().unwrap()["ctrlKey"] == false);

    rig.js("window.__meccha.length = 0").await;
    rig.act("mouse_click", json!({"index": ix[0], "modifiers": ["shift"]})).await.unwrap();
    let evs = rig.js_json("JSON.stringify(window.__meccha)").await;
    let c = of_type(evs.as_array().unwrap(), "click");
    assert!(c.last().unwrap()["shiftKey"] == true && c.last().unwrap()["ctrlKey"] == false, "{evs}");

    rig.js("window.__meccha.length = 0").await;
    rig.act("mouse_down", json!({"index": ix[0], "modifiers": ["ctrl"]})).await.unwrap();
    rig.act("mouse_up", json!({"index": ix[0], "modifiers": ["ctrl"]})).await.unwrap();
    let evs = rig.js_json("JSON.stringify(window.__meccha)").await;
    assert!(of_type(evs.as_array().unwrap(), "mousedown").last().unwrap()["ctrlKey"] == true, "{evs}");
    assert!(of_type(evs.as_array().unwrap(), "mouseup").last().unwrap()["ctrlKey"] == true, "{evs}");

    rig.js("window.__meccha.length = 0").await;
    let down = rig.act("key_down", json!({"key": "shift"})).await.unwrap();
    assert_eq!(down, r#"{"key": "shift", "held_modifiers": ["shift"]}"#);
    rig.act("mouse_click", json!({"index": ix[0]})).await.unwrap();
    let up = rig.act("key_up", json!({"key": "shift"})).await.unwrap();
    assert_eq!(up, r#"{"key": "shift", "held_modifiers": []}"#);
    let evs = rig.js_json("JSON.stringify(window.__meccha)").await;
    assert!(of_type(evs.as_array().unwrap(), "click").last().unwrap()["shiftKey"] == true, "held shift: {evs}");
    rig.js("window.__meccha.length = 0").await;
    rig.act("mouse_click", json!({"index": ix[0]})).await.unwrap();
    let evs = rig.js_json("JSON.stringify(window.__meccha)").await;
    assert!(of_type(evs.as_array().unwrap(), "click").last().unwrap()["shiftKey"] == false);
    let e = rig.act("mouse_click", json!({"index": ix[0], "modifiers": ["hyper"]})).await.unwrap_err();
    assert_eq!(e.to_string(), "KeyError: 'hyper'");

    // -- drag_native (test_drag_native)

    step("drag_native");
    rig.fixture("dnd.html").await;
    let center = |r: &Value| {
        (
            (f(&r["left"]) + f(&r["width"]) / 2.0).round() as i64,
            (f(&r["top"]) + f(&r["height"]) / 2.0).round() as i64,
        )
    };
    let (sx, sy) = center(&rig.js_json("JSON.stringify(document.getElementById('src').getBoundingClientRect())").await);
    let (ex, ey) = center(&rig.js_json("JSON.stringify(document.getElementById('tgt').getBoundingClientRect())").await);
    let r = rig.act_json("drag_native", json!({"x1": sx, "y1": sy, "x2": ex, "y2": ey})).await;
    assert_eq!(r, json!({"from": [sx, sy], "to": [ex, ey], "steps": 10, "page_started_drag": true}));
    let evs = rig.js_json("JSON.stringify(window.__meccha)").await;
    let pairs: Vec<(String, String)> = evs
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["type"].as_str().unwrap_or("").into(), e["target"].as_str().unwrap_or("").into()))
        .collect();
    for want in [("dragstart", "src"), ("dragover", "tgt"), ("drop", "tgt")] {
        assert!(pairs.iter().any(|(t, g)| t == want.0 && g == want.1), "{want:?} missing: {evs}");
    }
    rig.fixture("dnd.html").await;
    let r = rig.act_json("drag_native", json!({"x1": sx, "y1": sy, "x2": ex, "y2": ey, "steps": 4})).await;
    assert_eq!(r["steps"], 4);
    let evs = rig.js_json("JSON.stringify(window.__meccha)").await;
    assert!(evs.as_array().unwrap().iter().any(|e| e["type"] == "dragover" && e["target"] == "tgt"), "{evs}");
    rig.fixture("dnd.html").await;
    let out = rig.act("mouse_drag", json!({"x1": sx, "y1": sy, "x2": ex, "y2": ey})).await.unwrap();
    assert_eq!(out, format!("dragged ({sx},{sy})->({ex},{ey})"));
    let evs = rig.js_json("JSON.stringify(window.__meccha)").await;
    let types: Vec<&str> = evs.as_array().unwrap().iter().filter_map(|e| e["type"].as_str()).collect();
    assert!(!types.iter().any(|t| t.starts_with("drag")), "mouse_drag fired HTML5 drag events: {types:?}");
    assert!(types.contains(&"mousedown") && types.contains(&"mouseup"));
    // Interception was disarmed: the page's own drags work afterwards (a
    // second native drag still fires dragstart).
    rig.fixture("dnd.html").await;
    rig.act("drag_native", json!({"x1": sx, "y1": sy, "x2": ex, "y2": ey})).await.unwrap();
    let evs = rig.js_json("JSON.stringify(window.__meccha)").await;
    assert!(evs.as_array().unwrap().iter().any(|e| e["type"] == "drop"));

    // -- touch (test_universal_gaps)

    step("touch");
    rig.fixture("touch.html").await;
    let out = rig.act("touch_tap", json!({"x": 200, "y": 140})).await.unwrap();
    assert_eq!(out, "touch tap at (200,140)");
    let evs = rig.js_json("JSON.stringify(window.__mecchaTouch)").await;
    let types: Vec<&str> = evs.as_array().unwrap().iter().filter_map(|e| e["type"].as_str()).collect();
    assert_eq!(types, ["touchstart", "touchend"], "{evs}");
    assert!(evs.as_array().unwrap().iter().all(|e| e["isTrusted"] == true));
    assert!((f(&evs[0]["x"]) - 200.0).abs() <= 1.0 && (f(&evs[0]["y"]) - 140.0).abs() <= 1.0, "{evs}");
    rig.fixture("touch.html").await;
    let ix = rig.index_ids(&["pad"]).await;
    rig.act("touch_tap", json!({"index": ix[0]})).await.unwrap();
    let evs = rig.js_json("JSON.stringify(window.__mecchaTouch)").await;
    let types: Vec<&str> = evs.as_array().unwrap().iter().filter_map(|e| e["type"].as_str()).collect();
    assert_eq!(types, ["touchstart", "touchend"]);
    rig.fixture("touch.html").await;
    let out = rig.act("touch_swipe", json!({"x1": 150, "y1": 140, "x2": 300, "y2": 140, "steps": 3})).await.unwrap();
    assert_eq!(out, "touch swiped (150,140)->(300,140)");
    let evs = rig.js_json("JSON.stringify(window.__mecchaTouch)").await;
    let types: Vec<&str> = evs.as_array().unwrap().iter().filter_map(|e| e["type"].as_str()).collect();
    assert_eq!(types, ["touchstart", "touchend"], "{evs}");
    assert!((f(&evs[0]["x"]) - 150.0).abs() <= 1.0, "{evs}");
    let e = rig.act("touch_swipe", json!({"x1": 1, "y1": 1, "x2": 2, "y2": 2, "steps": 0})).await.unwrap_err();
    assert_eq!(e.to_string(), "ZeroDivisionError: division by zero");

    // -- keys: advertised list, unknown-key error, F-keys (test_universal_gaps)

    step("keys: advertised list, unknown-key error, F-keys");
    let keys = input::valid_keys();
    for k in ["f1", "f12", "shift", "control", "alt", "meta", "arrowdown", "insert", "enter", "pageup"] {
        assert!(keys.contains(&k), "{k}");
    }
    let e = rig.act("key_press", json!({"key": "nosuchkey"})).await.unwrap_err();
    assert!(e.message.contains("Valid named keys") && e.message.contains("f1") && e.message.contains("arrowdown"));
    rig.fixture("touch.html").await;
    rig.js("window.__k=[];window.addEventListener('keydown',e=>window.__k.push(e.key))").await;
    let out = rig.act("key_press", json!({"key": "f5"})).await.unwrap();
    assert!(out.starts_with("pressed f5 | focus: BODY (nothing focused) | frame: main"), "{out}");
    assert!(rig.js("JSON.stringify(window.__k)").await.as_str().unwrap().contains("F5"));

    rig.shutdown().await;
}

// ---------------------------------------------------------------------------
// Wheel with frame chaining

/// Mirrors test_mouse_wheel_frame_chaining (same-process and OOPIF).
#[tokio::test]
async fn wheel_scroll_chains_into_frames() {
    let Some(rig) = Rig::start().await else { return };
    let child_top = |fid: String| {
        let rig = &rig;
        async move { f(&rig.frame_js(&fid, "document.scrollingElement.scrollTop").await) }
    };

    rig.fixture("wheel_parent.html").await;
    let fid = rig.frame_id_for(&format!("{}/wheel_child.html", rig.base)).await;
    assert_eq!(child_top(fid.clone()).await, 0.0);
    assert_eq!(rig.js("window.scrollY").await, json!(0));
    let r = rig.act_json("mouse_wheel", json!({"x": 250, "y": 200, "dy": 400})).await;
    assert_eq!(r["frame_id"], json!(fid), "a same-process frame is still reported: {r}");
    assert!(wait_until(Duration::from_secs(5), || async { child_top(fid.clone()).await > 0.0 }).await, "iframe did not scroll");
    assert_eq!(rig.js("window.scrollY").await, json!(0), "outer page scrolled instead of the hovered iframe");

    rig.fixture("wheel_parent.html").await;
    let fid = rig.frame_id_for(&format!("{}/wheel_child.html", rig.base)).await;
    let r = rig.act("mouse_wheel", json!({"x": 900, "y": 400, "dy": 400})).await.unwrap();
    assert_eq!(r, r#"{"x": 900, "y": 400, "dx": 0, "dy": 400}"#);
    assert!(wait_until(Duration::from_secs(5), || async { f(&rig.js("window.scrollY").await) > 0.0 }).await);
    assert_eq!(child_top(fid.clone()).await, 0.0);

    rig.fixture("wheel_parent.html").await;
    let fid = rig.frame_id_for(&format!("{}/wheel_child.html", rig.base)).await;
    rig.act("mouse_wheel", json!({"x": 250, "y": 200, "dy": 100000})).await.unwrap();
    assert!(wait_until(Duration::from_secs(5), || async { child_top(fid.clone()).await > 2000.0 }).await);
    let maxed = child_top(fid.clone()).await;
    let before = f(&rig.js("window.scrollY").await);
    rig.act("mouse_wheel", json!({"x": 250, "y": 200, "dy": 400})).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(child_top(fid.clone()).await, maxed, "child scrolled past its own limit");
    assert!(f(&rig.js("window.scrollY").await) > before, "did not chain to the parent at the limit");

    // A real OOPIF (cross-site child).
    let child = format!("http://oopif-b.test:{}/wheel_child.html", rig.port);
    rig.goto(&format!("http://oopif-a.test:{}/wheel_oopif_parent.html?child={child}", rig.port)).await;
    let fid = rig.frame_id_for(&child).await;
    assert!(rig.inst.targets().iter().any(|t| t.target_id == fid && t.kind == "iframe"), "child is an OOPIF");
    assert_eq!(child_top(fid.clone()).await, 0.0);
    let r = rig.act_json("mouse_wheel", json!({"x": 250, "y": 200, "dy": 400})).await;
    assert_eq!(r["frame_id"], json!(fid), "{r}");
    assert!(wait_until(Duration::from_secs(5), || async { child_top(fid.clone()).await > 0.0 }).await, "OOPIF did not scroll");
    assert_eq!(rig.js("window.scrollY").await, json!(0));
    let r = rig.act_json("mouse_wheel", json!({"x": 900, "y": 400, "dy": 400})).await;
    assert!(r.get("frame_id").is_none(), "{r}");

    rig.shutdown().await;
}

// ---------------------------------------------------------------------------
// Keys

/// Its own test: the 11 real seconds pass beside the others.
#[tokio::test]
async fn key_hold_over_the_old_10_s_cap() {
    let Some(rig) = Rig::start().await else { return };
    rig.fixture("widget.html").await;
    rig.js("document.getElementById('paced-type-target').focus()").await;

    // -- key_hold over the old 10 s cap (test_key_hold); an int `seconds`

    step("key_hold over the old 10 s cap");
    // prints as Python's float (open item 3)
    rig.js("window.__mecchaKeys.length = 0").await;
    let acc = input::reset_stealth_timer();
    let out = acc.scope(rig.act("key_hold", json!({"key": "a", "seconds": 11}))).await.unwrap();
    eprintln!("OPEN ITEM 3: key_hold seconds=11 -> {out}");
    assert!(out.starts_with("held a for 11.0s | focus: "), "{out}");
    assert!((acc.seconds() - 11.0).abs() < 1e-9, "key_hold reports the requested hold: {}", acc.seconds());
    let ks = rig.js_json("JSON.stringify(window.__mecchaKeys)").await;
    let downs: Vec<&Value> = ks.as_array().unwrap().iter().filter(|k| k["type"] == "keydown" && k["key"] == "a").collect();
    let ups: Vec<&Value> = ks.as_array().unwrap().iter().filter(|k| k["type"] == "keyup" && k["key"] == "a").collect();
    assert!(!downs.is_empty() && !ups.is_empty(), "{ks}");
    assert!(f(&ups.last().unwrap()["timeStamp"]) - f(&downs[0]["timeStamp"]) >= 10500.0);
    assert!(downs[0]["isTrusted"] == true);
    let out = rig.act("key_hold", json!({"key": "b", "seconds": -1})).await.unwrap();
    assert!(out.starts_with("held b for 0s | "), "max(-1.0, 0) is the int 0: {out}");
    let out = rig.act("key_hold", json!({"key": "b", "seconds": 0})).await.unwrap();
    assert!(out.starts_with("held b for 0.0s | "), "{out}");

    rig.shutdown().await;
}

/// Mirrors test_type_paced, test_key_hold, test_key_hold_min,
/// test_foreground; settles open item 3; checks the evaluate override.
#[tokio::test]
async fn keys_typing_holds_and_foreground() {
    let Some(rig) = Rig::start().await else { return };

    // -- type_paced

    step("type_paced");
    rig.fixture("widget.html").await;
    rig.js("document.getElementById('paced-type-target').focus(); window.__mecchaKeys.length = 0").await;
    let r = rig.act_json("type_paced", json!({"text": "hi 2u", "cps": 20, "jitter_pct": 10})).await;
    assert_eq!((r["chars_typed"].clone(), r["chars_requested"].clone()), (json!(5), json!(5)), "{r}");
    let keys: Vec<&String> = r.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["chars_typed", "chars_requested", "elapsed_ms", "landing"]);
    assert_eq!(r["landing"], "focus: INPUT#paced-type-target | frame: main");
    assert_eq!(rig.js("document.getElementById('paced-type-target').value").await, "hi 2u");
    let ks = rig.js_json("JSON.stringify(window.__mecchaKeys)").await;
    let downs: Vec<&Value> = ks.as_array().unwrap().iter().filter(|k| k["type"] == "keydown").collect();
    assert_eq!(downs.iter().map(|k| k["key"].as_str().unwrap()).collect::<Vec<_>>(), ["h", "i", " ", "2", "u"]);
    assert!(downs.iter().all(|k| k["isTrusted"] == true));

    rig.js("document.getElementById('paced-type-target').focus(); window.__mecchaKeys.length = 0").await;
    let r = rig.act_json("type_paced", json!({"text": "1234567890", "cps": 5, "jitter_pct": 0})).await;
    assert_eq!(r["chars_typed"], 10);
    let ms = f(&r["elapsed_ms"]);
    assert!(ms >= 1400.0, "{r}");
    let ks = rig.js_json("JSON.stringify(window.__mecchaKeys)").await;
    let ts: Vec<f64> = ks.as_array().unwrap().iter().filter(|k| k["type"] == "keydown").map(|k| f(&k["timeStamp"])).collect();
    assert_eq!(ts.len(), 10);
    let gaps: Vec<f64> = ts.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(gaps.iter().all(|g| *g > 50.0), "{ts:?}");
    // 200 ms apart at 5 characters a second. A busy machine can only
    // stretch a gap, so the shortest one shows the pace is not slower.
    assert!(gaps.iter().cloned().fold(f64::MAX, f64::min) < 260.0, "{ts:?}");

    // -- key_press: every press reaches a frame poller (test_key_hold_min)

    step("key_press: every press reaches a frame poller");
    let seen = |rig: &Rig| {
        let p = rig.page.clone();
        async move { p.evaluate("window.__meccha.seen + '|' + window.__meccha.events").await.unwrap() }
    };
    rig.fixture("keypoll.html").await;
    let acc = input::reset_stealth_timer();
    for _ in 0..10 {
        acc.scope(rig.act("key_press", json!({"key": "z"}))).await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(seen(&rig).await, "10|10");
    assert!(acc.seconds() >= 10.0 * 0.040 - 1e-9, "each default 40 ms hold is stealth time: {}", acc.seconds());
    rig.fixture("keypoll_slow.html").await;
    for _ in 0..10 {
        rig.act("key_press", json!({"key": "z"})).await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(seen(&rig).await, "10|10");
    // A known frame interval shortens the hold (the /stream case).
    *rig.frames.lock().unwrap() = Some(Arc::new(FakeFrames {
        interval_s: Some(1.0 / 60.0),
        ..Default::default()
    }));
    rig.fixture("keypoll.html").await;
    for _ in 0..10 {
        rig.act("key_press", json!({"key": "z"})).await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(seen(&rig).await, "10|10");
    *rig.frames.lock().unwrap() = None;
    rig.fixture("keypoll.html").await;
    rig.act("key_press", json!({"key": "z", "hold_ms": 0})).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(seen(&rig).await.as_str().unwrap().split('|').nth(1), Some("1"));
    // Result text: combo with modifiers as given.
    let out = rig.act("key_press", json!({"key": "a", "modifiers": ["Ctrl"], "hold_ms": 0})).await.unwrap();
    assert!(out.starts_with("pressed Ctrl+a | focus: "), "{out}");

    // -- foreground (test_foreground)

    step("foreground");
    rig.fixture("widget.html").await;
    step("foreground: key_press");
    tokio::time::timeout(Duration::from_secs(30), rig.act("key_press", json!({"key": "a"})))
        .await
        .unwrap_or_else(|_| panic!("key_press did not finish in 30 s"))
        .unwrap();
    assert_eq!(rig.js("document.hasFocus() + '|' + document.visibilityState").await, "true|visible");
    step("foreground: evaluate window.open");
    let r = tokio::time::timeout(
        Duration::from_secs(30),
        rig.act_full("evaluate", json!({"code": "window.open(\"about:blank\"); \"opened\""})),
    )
    .await
    .unwrap_or_else(|_| panic!("evaluate window.open did not finish in 30 s"))
    .unwrap();
    assert_eq!(r.extracted_content.as_deref(), Some("opened"));
    tokio::time::sleep(Duration::from_millis(500)).await;
    step("foreground: key_press after the popup");
    tokio::time::timeout(Duration::from_secs(30), rig.act("key_press", json!({"key": "a"})))
        .await
        .unwrap_or_else(|_| panic!("key_press after the popup did not finish in 30 s"))
        .unwrap();
    step("foreground: focus state");
    assert_eq!(rig.js("document.hasFocus() + '|' + document.visibilityState").await, "true|visible");

    // -- evaluate override

    step("evaluate override");
    let r = rig.act_full("evaluate", json!({"code": "(function(){ null.x })()"})).await.unwrap();
    let err = r.error.unwrap();
    assert!(err.starts_with("JavaScript Execution Failed:\nJavaScript execution error: TypeError: Cannot read properties of null"), "{err}");
    assert!(err.contains("\n\nValidated Code (after quote fixing):\n(function(){ null.x })()\n"), "{err}");
    let r = rig.act_full("evaluate", json!({"code": "({a: 'é', b: [1, 2.5, null, true]})"})).await.unwrap();
    assert_eq!(r.extracted_content.as_deref(), Some(r#"{"a": "é", "b": [1, 2.5, null, true]}"#));
    assert_eq!(r.long_term_memory, r.extracted_content);
    for (code, want) in [("null", "None"), ("undefined", "undefined"), ("1 + 1", "2"), ("0.5", "0.5"), ("true", "True"), ("'s'", "s")] {
        let r = rig.act_full("evaluate", json!({"code": code})).await.unwrap();
        assert_eq!(r.extracted_content.as_deref(), Some(want), "{code}");
    }
    let r = rig
        .act_full("evaluate", json!({"code": "'see data:image/png;base64,AAAA= here'"}))
        .await
        .unwrap();
    assert_eq!(r.extracted_content.as_deref(), Some("see [Image] here"));
    assert_eq!(r.metadata, Some(json!({"images": ["data:image/png;base64,AAAA="]})));
    let r = rig.act_full("evaluate", json!({"code": "'x'.repeat(25000)"})).await.unwrap();
    let text = r.extracted_content.unwrap();
    assert!(text.ends_with("\n... [Truncated after 20000 characters]") && text.chars().count() == 19950 + 39);
    assert_eq!(
        r.long_term_memory.unwrap(),
        format!("JavaScript executed successfully, result length: {} characters.", text.chars().count())
    );
    let ev = rig.action("evaluate");
    assert!(ev.terminates_sequence());

    rig.shutdown().await;
}

// ---------------------------------------------------------------------------
// Frames

/// Mirrors test_frame_act, test_key_session_ambiguity, test_frame_keys,
/// test_focus_theft, and the OOPIF offset / synthetic-index paths.
#[tokio::test]
async fn frames_keys_and_frame_act() {
    let Some(rig) = Rig::start().await else { return };
    let child = format!("{}/frame_child.html", rig.xorigin);
    let load = |path: &'static str| {
        let rig = &rig;
        async move {
            let child = format!("{}/{path}", rig.xorigin);
            rig.goto(&format!("{}/frames.html?child={child}", rig.base)).await;
            rig.frame_id_for(&child).await
        }
    };
    let xlog = |fid: String| {
        let rig = &rig;
        async move {
            let raw = rig.frame_js(&fid, "document.getElementById('xlog').textContent").await;
            let s = raw.as_str().unwrap_or("").to_string();
            if s.is_empty() {
                Vec::new()
            } else {
                serde_json::from_str::<Vec<Value>>(&s).unwrap()
            }
        }
    };
    let ctx = rig.ctx();
    let frame_act = |name: &'static str, params: Value| {
        let ctx = ctx.clone();
        async move { input::frame_act(&ctx, name, params.as_object().unwrap()).await }
    };

    // -- frame_act click / input (test_frame_act)

    step("frame_act click / input");
    let fid = load("frame_child.html").await;
    assert_eq!(fid, rig.frame_id_for(&child).await);
    let r = frame_act("click", json!({"frame_id": fid, "selector": "#btn"})).await.unwrap();
    let rep: Value = serde_json::from_str(r.extracted_content.as_deref().unwrap()).unwrap();
    assert!(f(&rep["x"]) > 0.0 && f(&rep["y"]) > 0.0, "{rep}");
    let keys: Vec<&String> = rep.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["x", "y", "frame_id", "selector"]);
    let evs = xlog(fid.clone()).await;
    let clicks: Vec<&Value> = evs.iter().filter(|e| e["type"] == "click").collect();
    assert!(clicks.len() == 1 && clicks[0]["isTrusted"] == true, "{evs:?}");

    let fid = load("frame_child.html").await;
    let r = frame_act("input", json!({"frame_id": fid, "selector": "#inp", "text": "hello-frame", "clear": true})).await.unwrap();
    let rep: Value = serde_json::from_str(r.extracted_content.as_deref().unwrap()).unwrap();
    assert_eq!(rep["typed"], "hello-frame");
    assert_eq!(rig.frame_js(&fid, "document.getElementById('inp').value").await, "hello-frame");
    frame_act("input", json!({"frame_id": fid, "selector": "#inp", "text": "first"})).await.unwrap();
    frame_act("input", json!({"frame_id": fid, "selector": "#inp", "text": "second", "clear": true})).await.unwrap();
    assert_eq!(rig.frame_js(&fid, "document.getElementById('inp').value").await, "second");

    let e = frame_act("click", json!({"frame_id": "no-such-frame", "selector": "#x"})).await.unwrap_err();
    assert_eq!(e.to_string(), "ValueError: unknown frame_id 'no-such-frame'; list frames via GET /frames");
    let e = frame_act("click", json!({"frame_id": fid, "selector": "#missing"})).await.unwrap_err();
    assert_eq!(e.message, format!("selector '#missing' matched nothing in frame '{fid}'"));
    let e = frame_act("click", json!({"frame_id": fid, "selector": "#dup"})).await.unwrap_err();
    assert_eq!(e.message, format!("selector '#dup' matched 2 elements in frame '{fid}'; narrow the selector"));

    let fid = load("frame_child.html").await;
    let r = rig.act_json("mouse_hold", json!({"frame_id": fid, "selector": "#btn", "seconds": 1})).await;
    assert!(f(&r["held"]) >= 0.9);
    let evs = xlog(fid.clone()).await;
    let (d, u): (Vec<&Value>, Vec<&Value>) = (
        evs.iter().filter(|e| e["type"] == "mousedown").collect(),
        evs.iter().filter(|e| e["type"] == "mouseup").collect(),
    );
    assert!(d.len() == 1 && u.len() == 1 && d[0]["isTrusted"] == true, "{evs:?}");

    let fid = load("frame_child.html").await;
    rig.act(
        "mouse_drag",
        json!({"frame_id1": fid, "selector1": "#btn", "frame_id2": fid, "selector2": "#inp"}),
    )
    .await
    .unwrap();
    let evs = xlog(fid.clone()).await;
    let (d, u): (Vec<&Value>, Vec<&Value>) = (
        evs.iter().filter(|e| e["type"] == "mousedown").collect(),
        evs.iter().filter(|e| e["type"] == "mouseup").collect(),
    );
    assert!(d.len() == 1 && u.len() == 1, "{evs:?}");
    assert!(f(&d[0]["y"]) < 70.0 && f(&u[0]["y"]) > 70.0, "{evs:?}");

    let fid = load("react_sync_child.html").await;
    let r = frame_act("input", json!({"frame_id": fid, "selector": "#ta", "text": "hello", "clear": false})).await.unwrap();
    assert!(r.extracted_content.unwrap().contains("\"typed\": \"hello\""));
    assert_eq!(rig.frame_js(&fid, "document.getElementById('ta').value").await, "hello");
    assert_eq!(rig.frame_js(&fid, "document.getElementById('submit').disabled").await, json!(false));

    // -- key session ambiguity (test_key_session_ambiguity)

    step("key session ambiguity");
    let fid = load("frame_child.html").await;
    let e = rig.act("type_paced", json!({"frame_id": fid, "selector": "#dup", "text": "hi"})).await.unwrap_err();
    assert!(e.message.contains("matched") && e.message.contains("#dup"), "{e}");
    assert_eq!(rig.frame_js(&fid, "document.querySelectorAll('#dup')[1].value").await, "fresh-visible");
    let e = rig.act("key_press", json!({"frame_id": fid, "selector": "#dup", "key": "a"})).await.unwrap_err();
    assert!(e.message.contains("matched 2 elements") && e.message.contains("#dup"), "{e}");
    let e = rig.act("key_press", json!({"frame_id": fid, "selector": "#nothing", "key": "a"})).await.unwrap_err();
    assert_eq!(e.message, format!("selector '#nothing' matched nothing in frame '{fid}'"));
    let r = rig.act_json("type_paced", json!({"frame_id": fid, "selector": "#inp", "text": "hi"})).await;
    assert!(r["landing"].as_str().unwrap().contains(&format!("frame: {fid}")), "{r}");

    // -- keys into a real OOPIF (test_frame_keys)

    step("keys into a real OOPIF");
    let oop_child = format!("http://oopif-b.test:{}/frame_child.html", rig.port);
    rig.goto(&format!("http://oopif-a.test:{}/frames.html?child={oop_child}", rig.port)).await;
    let ofid = rig.frame_id_for(&oop_child).await;
    assert!(rig.inst.targets().iter().any(|t| t.target_id == ofid && t.kind == "iframe"));
    let child_keys = |fid: String| {
        let x = xlog(fid);
        async move { x.await.into_iter().filter(|e| e["type"] == "keydown").collect::<Vec<_>>() }
    };
    let out = rig.act("key_press", json!({"key": "q"})).await.unwrap();
    assert!(out.contains("focus:") && out.contains("frame: main"), "{out}");
    let hint = out.split(" | hint: ").nth(1).unwrap_or_else(|| panic!("no hint: {out}"));
    assert!(hint.starts_with("nothing in the main document had focus and the page has "), "{out}");
    assert!(
        hint.ends_with(" other frame(s); if the target lives in one (a game, emulator, editor), pass frame_id from GET /frames"),
        "{out}"
    );
    assert!(child_keys(ofid.clone()).await.is_empty());
    let out = rig.act("key_press", json!({"key": "q", "frame_id": ofid})).await.unwrap();
    assert!(out.contains(&format!("frame: {ofid}")), "{out}");
    let ks = child_keys(ofid.clone()).await;
    assert!(ks.len() == 1 && ks[0]["isTrusted"] == true && ks[0]["key"] == "q", "{ks:?}");
    let out = rig.act("key_hold", json!({"key": "arrowright", "seconds": 0.2, "frame_id": ofid})).await.unwrap();
    assert!(out.starts_with("held arrowright for 0.2s | ") && out.contains(&format!("frame: {ofid}")), "{out}");
    rig.act("type_paced", json!({"text": "ab", "cps": 24, "jitter_pct": 0, "frame_id": ofid, "selector": "#inp"}))
        .await
        .unwrap();
    rig.act("key_press", json!({"key": "enter", "frame_id": ofid})).await.unwrap();
    let ks: Vec<String> = child_keys(ofid.clone())
        .await
        .iter()
        .map(|k| k["key"].as_str().unwrap_or("").to_string())
        .collect();
    assert_eq!(ks, ["q", "ArrowRight", "a", "b", "Enter"]);
    let v = rig.frame_js(&ofid, "document.getElementById('inp').value").await;
    assert!(v.as_str().unwrap().ends_with("ab"), "{v}");

    // -- OOPIF index: the frame owner's offset is added

    step("OOPIF index: the frame owner's offset is added");
    let ix = rig.index_ids(&["btn"]).await;
    let node = rig.index.lock().unwrap().engine_node(ix[0] as u64).unwrap();
    assert!(node.session_id.is_some(), "the OOPIF button was indexed on its own session");
    let b = rig.act_json("element_bounds", json!({"index": ix[0]})).await;
    // frames.html puts the iframe at (50,50) with a default 2px border.
    assert!((f(&b["x"]) - 72.0).abs() <= 3.0 && (f(&b["y"]) - 72.0).abs() <= 3.0, "{b}");
    assert_eq!(b["frame_target_id"], json!(ofid));
    let before = child_keys(ofid.clone()).await.len();
    rig.act("mouse_click", json!({"index": ix[0]})).await.unwrap();
    let evs = xlog(ofid.clone()).await;
    assert!(evs.iter().any(|e| e["type"] == "click" && e["isTrusted"] == true), "{evs:?}");
    assert_eq!(child_keys(ofid.clone()).await.len(), before);

    // -- frame_interactive + a synthetic index

    step("frame_interactive + a synthetic index");
    let ctx = rig.ctx();
    let items = input::frame_interactive(ctx.page.cdp(), &rig.inst, ctx.page.session_id(), &ofid).await.unwrap();
    let btn = items.iter().find(|i| i["id"] == "btn").unwrap_or_else(|| panic!("{items:?}"));
    assert_eq!(btn["selector"], "#btn");
    assert_eq!(btn["via"], "markup");
    let keys: Vec<&String> = btn.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["tag", "id", "role", "text", "selector", "x", "y", "w", "h", "via"]);
    rig.set_synthetic(vec![(
        100000,
        SyntheticEntry {
            frame_id: ofid.clone(),
            selector: "#btn".into(),
            ..Default::default()
        },
    )]);
    let b = rig.act_json("element_bounds", json!({"index": 100000})).await;
    assert_eq!(b["synthetic"], json!(true));
    assert_eq!(b["selector"], "#btn");
    assert_eq!(b["frame_id"], json!(ofid));
    assert_eq!(b["frame_target_id"], Value::Null);
    // The capture package's /shot clip_index and marks resolve the same synthetic index
    // through the input package's resolver once linked.
    let links = meccha_browser::capture::CaptureLinks {
        index: Some(rig.index.lock().unwrap().clone()),
        ..Default::default()
    };
    let unlinked = links.resolver().unwrap();
    let e = unlinked.resolve_index(&rig.page, 100000).await.unwrap_err();
    assert!(e.message.contains("not linked"), "{e}");
    input::link_capture(&rig.state, links);
    let resolver = meccha_browser::capture::links(&rig.state).resolver().unwrap();
    let bx = resolver.resolve_index(&rig.page, 100000).await.unwrap();
    for (got, key) in bx.iter().zip(["x", "y", "w", "h"]) {
        assert!((got - f(&b[key])).abs() < 0.5, "{bx:?} vs {b}");
    }
    assert!((f(&b["x"]) - 72.0).abs() <= 3.0, "{b}");
    let e = rig.act("mouse_click", json!({"index": 100001})).await.unwrap_err();
    assert!(e.message.starts_with("stale synthetic index 100001: cross-origin frames were re-indexed"), "{e}");
    // No session leak: the OOPIF keeps exactly its one core session.
    let t = rig.inst.registry().get(&ofid).unwrap();
    assert!(t.session_id.is_some());

    // -- focus theft (test_focus_theft)

    step("focus theft");
    for (host, childp) in [("frames.html", "focus_thief.html"), ("frames_sibling_thief.html", "keygame.html")] {
        let c = format!("http://oopif-b.test:{}/{childp}", rig.port);
        rig.goto(&format!("http://oopif-a.test:{}/{host}?child={c}", rig.port)).await;
        let fid = rig.frame_id_for(&c).await;
        tokio::time::sleep(Duration::from_millis(600)).await;
        for _ in 0..5 {
            rig.act("key_press", json!({"key": "z", "frame_id": fid})).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(rig.frame_js(&fid, "document.getElementById('log').textContent").await, "5", "{host}");
        rig.act("key_hold", json!({"key": "z", "seconds": 0.5, "frame_id": fid})).await.unwrap();
        rig.act("key_press", json!({"key": "z", "frame_id": fid})).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(rig.frame_js(&fid, "document.getElementById('log').textContent").await, "7", "{host}");
    }

    rig.shutdown().await;
}

// ---------------------------------------------------------------------------
// Dialogs

/// Mirrors test_dialogs (auto-resolve regression, manual mode).
#[tokio::test]
async fn dialogs_auto_and_manual() {
    let Some(rig) = Rig::start().await else { return };
    step("dialogs: auto");
    rig.fixture("dialogs.html").await;
    let result = |rig: &Rig| {
        let p = rig.page.clone();
        async move { p.evaluate("window.__meccha.result").await.unwrap() }
    };
    let ix = rig.index_ids(&["btn-alert", "btn-confirm", "btn-prompt"]).await;
    for (i, want) in [(0, "alert:done"), (1, "confirm:true"), (2, "prompt:null")] {
        rig.js("window.__meccha.result = 'none'").await;
        rig.act("mouse_click", json!({"index": ix[i]})).await.unwrap();
        assert!(wait_until(Duration::from_secs(10), || async { result(&rig).await == want }).await, "{want}");
    }
    assert_eq!(input::pending_dialog(&rig.state, &rig.inst), None);
    assert_eq!(
        input::last_dialog(&rig.state, &rig.inst),
        Some(json!({"type": "prompt", "message": "name?", "resolved": "dismiss"}))
    );
    assert_eq!(
        input::closed_popup_messages(&rig.state, &rig.inst),
        vec!["[alert] hello".to_string(), "[confirm] ok?".into(), "[prompt] name?".into()]
    );

    step("dialogs: manual confirm");
    assert_eq!(rig.act("dialog_mode", json!({"mode": "MANUAL"})).await.unwrap(), "dialog_mode set to manual");
    let e = rig.act("dialog_mode", json!({"mode": "Never"})).await.unwrap_err();
    assert_eq!(e.message, "mode must be \"auto\" or \"manual\", got 'never'");
    let e = rig.act("resolve_dialog", json!({})).await.unwrap_err();
    assert!(e.message.starts_with("no dialog is currently pending"), "{e}");
    let click = |idx: i64| {
        let ctx = rig.ctx();
        let a = rig.action("mouse_click");
        tokio::spawn(async move { a.run(&ctx, json!({"index": idx}).as_object().cloned().unwrap()).await })
    };
    rig.js("window.__meccha.result = 'none'").await;
    let pending_click = click(ix[1]);
    assert!(wait_until(Duration::from_secs(10), || async {
        input::pending_dialog(&rig.state, &rig.inst).is_some_and(|p| p["type"] == "confirm")
    })
    .await);
    let p = input::pending_dialog(&rig.state, &rig.inst).unwrap();
    assert_eq!(p["message"], "ok?");
    assert_eq!(p["session_id"], json!(rig.page.session_id()));
    let out = rig.act("resolve_dialog", json!({"accept": false})).await.unwrap();
    assert_eq!(out, r#"{"type": "confirm", "message": "ok?", "resolved": "dismiss"}"#);
    let joined = tokio::time::timeout(Duration::from_secs(10), pending_click).await;
    step(&format!("dialogs: click task joined: {}", joined.is_ok()));
    assert!(wait_until(Duration::from_secs(10), || async { result(&rig).await == "confirm:false" }).await);
    assert_eq!(input::pending_dialog(&rig.state, &rig.inst), None);
    assert_eq!(input::last_dialog(&rig.state, &rig.inst).unwrap()["resolved"], "dismiss");

    step("dialogs: manual prompt");
    rig.js("window.__meccha.result = 'none'").await;
    let pending_click = click(ix[2]);
    assert!(wait_until(Duration::from_secs(10), || async {
        input::pending_dialog(&rig.state, &rig.inst).is_some_and(|p| p["type"] == "prompt")
    })
    .await);
    assert_eq!(input::pending_dialog(&rig.state, &rig.inst).unwrap()["message"], "name?");
    let out = rig.act("resolve_dialog", json!({"accept": true, "text": "Ada"})).await.unwrap();
    assert_eq!(out, r#"{"type": "prompt", "message": "name?", "resolved": "accept", "text": "Ada"}"#);
    let joined = tokio::time::timeout(Duration::from_secs(10), pending_click).await;
    step(&format!("dialogs: click task joined: {}", joined.is_ok()));
    assert!(wait_until(Duration::from_secs(10), || async { result(&rig).await == "prompt:\"Ada\"" }).await);
    assert_eq!(input::last_dialog(&rig.state, &rig.inst).unwrap()["resolved"], "accept");

    step("dialogs: stop_loading dismisses");
    let pending_click = click(ix[0]);
    assert!(wait_until(Duration::from_secs(10), || async { input::pending_dialog(&rig.state, &rig.inst).is_some() }).await);
    let t0 = Instant::now();
    let out = rig.act("stop_loading", json!({})).await.unwrap();
    assert_eq!(out, "stopped in-flight navigation; dismissed a blocking JS dialog");
    // Behind the dialog it would wait out the 60 s command timeout.
    assert!(t0.elapsed() < Duration::from_secs(30), "stop_loading stalled behind the dialog: {:?}", t0.elapsed());
    assert_eq!(input::pending_dialog(&rig.state, &rig.inst), None);
    assert_eq!(
        input::last_dialog(&rig.state, &rig.inst),
        Some(json!({"type": "unknown", "resolved": "dismiss (via stop_loading)"}))
    );
    let joined = tokio::time::timeout(Duration::from_secs(10), pending_click).await;
    step(&format!("dialogs: click task joined: {}", joined.is_ok()));
    step("dialogs: stop_loading idle");
    rig.act("dialog_mode", json!({"mode": "auto"})).await.unwrap();
    let out = rig.act("stop_loading", json!({})).await.unwrap();
    assert_eq!(out, "stopped in-flight navigation; interrupted a hung script");

    rig.shutdown().await;
}

// ---------------------------------------------------------------------------
// Visual change, screenshots, batch

/// Mirrors test_wait_for_visual_change, test_visual_change_fast,
/// test_batch_action and the painted-canvas capture of test_universal_gaps.
#[tokio::test]
async fn visual_change_screenshot_and_batch() {
    let Some(rig) = Rig::start().await else { return };

    // -- wait_for_visual_change, capture loop

    step("wait_for_visual_change, capture loop");
    rig.fixture("widget.html").await;
    let center = |rig: &Rig| {
        let p = rig.page.clone();
        async move {
            let r: Value = serde_json::from_str(
                p.evaluate(
                    "document.getElementById('color-change-target').scrollIntoView();\
                     JSON.stringify(document.getElementById('color-change-target').getBoundingClientRect())",
                )
                .await
                .unwrap()
                .as_str()
                .unwrap(),
            )
            .unwrap();
            (f(&r["x"]) + f(&r["width"]) / 2.0, f(&r["y"]) + f(&r["height"]) / 2.0)
        }
    };
    let (cx, cy) = center(&rig).await;
    let set_off = std::time::Instant::now();
    rig.js("window.__mecchaTriggerColorChange(1500)").await;
    let r = rig
        .act_json("wait_for_visual_change", json!({"x": cx, "y": cy, "w": 20, "h": 20, "timeout_seconds": 60, "threshold": 30}))
        .await;
    assert!(r["changed"] == true, "{r}");
    // Woken by the change 1.5 s in, not before and not by the timeout. (Its
    // own clock starts later, when the first picture is there.)
    assert!(set_off.elapsed() >= Duration::from_millis(1500) && f(&r["elapsed_ms"]) <= 30_000.0, "{r}");
    assert!(f(&r["after"][1]) - f(&r["before"][1]) > 50.0, "{r}");
    let keys: Vec<&String> = r.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["changed", "elapsed_ms", "before", "after"]);
    rig.fixture("widget.html").await;
    let (cx, cy) = center(&rig).await;
    let r = rig
        .act_json("wait_for_visual_change", json!({"x": cx, "y": cy, "w": 20, "h": 20, "timeout_seconds": 1, "threshold": 30}))
        .await;
    assert!(r["changed"] == false && f(&r["elapsed_ms"]) >= 900.0, "{r}");
    let e = rig.act("wait_for_visual_change", json!({"x": 1})).await.unwrap_err();
    assert_eq!(e.message, "wait_for_visual_change needs an element \"index\" or explicit \"x\",\"y\"");

    // -- fast path through the pushed-frame store (test_visual_change_fast)

    step("fast path through the pushed-frame store");
    let answer = json!({"changed": true, "elapsed_ms": 17, "before": [192, 57, 43], "after": [46, 204, 113], "via": "pushed-frames"});
    *rig.frames.lock().unwrap() = Some(Arc::new(FakeFrames {
        wait_answer: Some(answer.clone()),
        ..Default::default()
    }));
    rig.fixture("reaction.html").await;
    rig.js("arm(0, 1)").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let body = rig
        .act_json(
            "batch",
            json!({"steps": [
                {"action": "wait_for_visual_change", "params": {"x": 250, "y": 250, "w": 120, "h": 120, "timeout_seconds": 3, "threshold": 30}},
                {"action": "mouse_click", "params": {"x": 250, "y": 250, "straight": true}}], "fast": true}),
        )
        .await;
    assert_eq!(body["ok"], true, "{body}");
    let first: Value = serde_json::from_str(body["steps"][0]["extracted_content"].as_str().unwrap()).unwrap();
    assert_eq!(first, answer);
    let rounds = rig.js_json("JSON.stringify(window.__meccha.rounds)").await;
    assert!(rounds[0].get("reaction_ms").is_some(), "{rounds}");
    *rig.frames.lock().unwrap() = None;

    // -- screenshot: painted canvas, always persisted, unique names

    step("screenshot: painted canvas, always persisted, unique names");
    rig.fixture("painted.html").await;
    let r = rig.act_full("screenshot", json!({})).await.unwrap();
    let text = r.extracted_content.clone().unwrap();
    let path = text.strip_prefix("Screenshot saved to ").unwrap().to_string();
    assert!(path.starts_with(rig.fs_dir().to_str().unwrap()), "{path}");
    let name = Path::new(&path).file_name().unwrap().to_str().unwrap().to_string();
    assert!(name.starts_with("screenshot_") && name.ends_with("_1.png"), "{name}");
    assert_eq!(r.long_term_memory.unwrap(), format!("Screenshot saved to {name}. Full path: {path}"));
    assert_eq!(r.attachments, vec![path.clone()]);
    let png = std::fs::read(&path).unwrap();
    let px = meccha_browser::capture::img::open(&png).unwrap().rgb();
    let (w, h) = (px.width, px.height);
    let at = |x: u32, y: u32| {
        let i = ((y * w + x) as usize) * px.channels;
        [px.data[i], px.data[i + 1], px.data[i + 2]]
    };
    assert_eq!(at(w / 2, h / 4), [0xd7, 0x26, 0x3d], "top half is #d7263d");
    assert_eq!(at(w / 2, h * 3 / 4), [0x1b, 0x98, 0xe0], "bottom half is #1b98e0");
    let r2 = rig.act("screenshot", json!({})).await.unwrap();
    assert!(r2.ends_with("_2.png") && r2 != text, "{r2}");
    let r3 = rig.act("screenshot", json!({"file_name": "My Shot"})).await.unwrap();
    assert!(r3.replace('\\', "/").ends_with("/My-Shot.png"), "{r3}");
    // A live frame (JPEG) is saved as is, with its age; an explicit .png
    // name gets it re-encoded as a real PNG (the capture package's action fills the slot).
    let jpeg = {
        let r = rig
            .page
            .send("Page.captureScreenshot", json!({"format": "jpeg", "quality": 80}))
            .await
            .unwrap();
        meccha_browser::cdp::decode_base64_field(&r, "data").unwrap()
    };
    assert!(jpeg.starts_with(&[0xff, 0xd8]));
    *rig.frames.lock().unwrap() = Some(Arc::new(FakeFrames {
        capture: Some((jpeg.clone(), json!({"id": 3, "age_ms": 12, "source": "screencast"}))),
        ..Default::default()
    }));
    let r4 = rig.act("screenshot", json!({})).await.unwrap();
    assert!(r4.ends_with(".jpg (live frame, 12ms old)"), "{r4}");
    let p4 = r4.strip_prefix("Screenshot saved to ").unwrap().trim_end_matches(" (live frame, 12ms old)");
    assert_eq!(std::fs::read(p4).unwrap(), jpeg);
    let r5 = rig.act("screenshot", json!({"file_name": "frame.png"})).await.unwrap();
    assert!(r5.replace('\\', "/").ends_with("/frame.png (live frame, 12ms old)"), "{r5}");
    let p5 = r5.strip_prefix("Screenshot saved to ").unwrap().trim_end_matches(" (live frame, 12ms old)");
    let png5 = std::fs::read(p5).unwrap();
    assert!(png5.starts_with(b"\x89PNG"));
    let top = meccha_browser::capture::img::open(&png5).unwrap().rgb();
    let i = (((top.height / 4) * top.width + top.width / 2) as usize) * top.channels;
    let near = |a: u8, b: u8| (a as i32 - b as i32).abs() <= 8;
    assert!(
        near(top.data[i], 0xd7) && near(top.data[i + 1], 0x26) && near(top.data[i + 2], 0x3d),
        "the re-encoded PNG is the live frame's pixels"
    );
    *rig.frames.lock().unwrap() = None;

    // -- batch (test_batch_action)

    step("batch");
    rig.fixture("widget.html").await;
    let ix = rig.index_ids(&["plain-btn", "target-btn"]).await;
    rig.js("window.__meccha.length = 0").await;
    let body = rig
        .act_json(
            "batch",
            json!({"steps": [{"action": "mouse_click", "params": {"index": ix[0]}}, {"action": "mouse_click", "params": {"index": ix[1]}}]}),
        )
        .await;
    assert_eq!(body["ok"], true);
    assert_eq!(body["steps"].as_array().unwrap().len(), 2);
    assert!(body["steps"].as_array().unwrap().iter().all(|s| s["ok"] == true && s["action"] == "mouse_click"));
    let evs = rig.js_json("JSON.stringify(window.__meccha)").await;
    for t in ["plain", "target"] {
        let downs = of_type(&events(&evs, Some(t)), "mousedown").len();
        assert_eq!(downs, 1, "{t}: {evs}");
    }
    rig.js("window.__meccha.length = 0").await;
    let body = rig
        .act_json(
            "batch",
            json!({"steps": [
                {"action": "mouse_click", "params": {"index": ix[0]}},
                {"action": "mouse_click", "params": {"index": 99999}},
                {"action": "mouse_click", "params": {"index": ix[1]}}]}),
        )
        .await;
    assert_eq!(body["ok"], false);
    let steps = body["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 2, "{body}");
    assert!(steps[0]["ok"] == true && steps[1]["ok"] == false);
    assert!(steps[1]["error"].as_str().unwrap().contains("99999"));
    let evs = rig.js_json("JSON.stringify(window.__meccha)").await;
    assert!(
        of_type(&events(&evs, Some("target")), "mousedown").is_empty(),
        "the step after the failure ran: {evs}"
    );
    let body = rig.act_json("batch", json!({"steps": [{"params": {"index": 0}}]})).await;
    assert_eq!(body, json!({"ok": false, "steps": [{"ok": false, "error": "batch step missing \"action\""}]}));
    // How many pointer positions the page saw, those merged into one event
    // included.
    rig.js("window.__moves = 0; addEventListener('pointermove', e => { window.__moves += e.getCoalescedEvents().length || 1; }); 0").await;
    let timed = |fast: bool| {
        let rig = &rig;
        async move {
            rig.js("window.__moves = 0").await;
            let t0 = Instant::now();
            let acc = input::reset_stealth_timer();
            let body = acc
                .scope(rig.act_json(
                    "batch",
                    json!({"steps": [
                        {"action": "mouse_move", "params": {"x": 40, "y": 40, "straight": true}},
                        {"action": "mouse_move", "params": {"x": 900, "y": 600}}], "fast": fast}),
                ))
                .await;
            assert_eq!(body["ok"], true, "{body}");
            let took = t0.elapsed().as_secs_f64();
            tokio::time::sleep(Duration::from_millis(100)).await;
            (took, acc.seconds(), f(&rig.js("window.__moves").await))
        }
    };
    let (slow, slow_stealth, curve) = timed(false).await;
    let (_, fast_stealth, straight) = timed(true).await;
    assert!(slow > 0.08, "default batch kept no WindMouse timing: {slow}");
    assert!(curve > 10.0 && straight <= 2.0, "fast did not skip WindMouse: {curve} positions vs {straight}");
    assert!(slow_stealth > 0.05 && fast_stealth == 0.0, "{slow_stealth} {fast_stealth}");
    // Without a dispatcher, batch says so.
    let ctx = rig.ctx_with(None);
    let e = rig.action("batch").run(&ctx, json!({"steps": []}).as_object().cloned().unwrap()).await.unwrap_err();
    assert_eq!(e.to_string(), "RuntimeError: batch is unavailable: no step dispatcher was wired up");

    rig.shutdown().await;
}

/// A game that looks at its keys and buttons once per frame, and takes 120 ms
/// for a frame, as 3D without a graphics card does: no press falls between two
/// frames, and two presses are two.
#[tokio::test]
async fn a_slow_game_misses_no_press() {
    let Some(rig) = Rig::start().await else { return };
    rig.fixture("widget.html").await;
    rig.js(
        "(() => { const s = window.game = {z: 0, b: 0}, down = {}, was = {}; \
addEventListener('keydown', (e) => { down[e.key] = true; }, true); addEventListener('keyup', (e) => { down[e.key] = false; }, true); \
addEventListener('mousedown', () => { down.b = true; }, true); addEventListener('mouseup', () => { down.b = false; }, true); \
const frame = () => { for (const k of ['z', 'b']) { if (down[k] && !was[k]) s[k]++; was[k] = down[k]; } \
const t = performance.now(); while (performance.now() - t < 120); requestAnimationFrame(frame); }; requestAnimationFrame(frame); })()",
    )
    .await;
    for _ in 0..4 {
        rig.act("key_press", json!({"key": "z"})).await.unwrap();
    }
    rig.act("key_down", json!({"key": "z"})).await.unwrap();
    rig.act("key_up", json!({"key": "z"})).await.unwrap();
    rig.act("mouse_click", json!({"x": 400, "y": 300})).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.js("JSON.stringify(window.game)").await, r#"{"z":5,"b":1}"#);
    rig.shutdown().await;
}

/// A nested ad that grabs the focus every 10 ms, so a steal falls into
/// every gap between two messages: no press may be lost, no key may reach
/// the ad, and `input` types its whole text into the clicked field. (The
/// The contract fixtures steal every 200 ms, which hits such a gap only now and
/// then: 8 of 120 presses lost and 13 of 20 texts cut short before the fix.)
#[tokio::test]
async fn a_relentless_focus_thief_gets_no_keys() {
    let Some(rig) = Rig::start().await else { return };
    let c = format!("http://oopif-b.test:{}/focus_thief.html", rig.port);
    rig.goto(&format!("http://oopif-a.test:{}/frames.html?child={c}", rig.port)).await;
    let fid = rig.frame_id_for(&c).await;
    // The ad is same-origin with the game frame: count its trusted keys and
    // speed it up from there. The page is ready once the ad has loaded.
    let hook = "(() => { const ad = document.getElementById('ad'); const d = ad && ad.contentDocument; \
const t = d && d.readyState === 'complete' && d.getElementById('t'); if (!t) return false; \
const root = document.documentElement; root.dataset.stolen = '0'; root.dataset.grabs = '0'; \
ad.contentWindow.addEventListener('keydown', (e) => { if (e.isTrusted) root.dataset.stolen++; }, true); \
ad.contentWindow.addEventListener('focus', (e) => { if (e.target === ad.contentWindow) root.dataset.grabs++; }, true); \
const i = document.createElement('input'); i.id = 'field'; i.style.cssText = 'position:absolute;left:220px;top:10px;width:150px'; \
document.body.appendChild(i); setInterval(() => t.focus(), 10); return true; })()";
    assert!(wait_until(Duration::from_secs(15), || async { rig.frame_js(&fid, hook).await == true }).await);
    let read = |what: &'static str| rig.frame_js(&fid, what);

    for _ in 0..20 {
        rig.act("key_press", json!({"key": "z", "frame_id": fid})).await.unwrap();
    }
    rig.act("key_hold", json!({"key": "z", "seconds": 0.3, "frame_id": fid})).await.unwrap();
    rig.act("key_press", json!({"key": "z", "frame_id": fid})).await.unwrap();
    // The page samples its keys once per animation frame.
    let count = "document.getElementById('log').textContent";
    wait_until(Duration::from_secs(5), || async { read(count).await == "22" }).await;
    assert_eq!(read(count).await, "22");
    assert_eq!(read("document.documentElement.dataset.stolen").await, "0");

    let text = "the quick brown fox 0123456789";
    for _ in 0..3 {
        let p = json!({"frame_id": fid, "selector": "#field", "text": text});
        input::frame_act(&rig.ctx(), "input", p.as_object().unwrap()).await.unwrap();
        assert_eq!(read("document.getElementById('field').value").await, text);
    }
    rig.act("type_paced", json!({"text": "!?", "cps": 24, "jitter_pct": 0, "frame_id": fid, "selector": "#field"}))
        .await
        .unwrap();
    assert_eq!(read("document.getElementById('field').value").await, format!("{text}!?"));
    assert_eq!(read("document.documentElement.dataset.stolen").await, "0");
    let grabs: u64 = read("document.documentElement.dataset.grabs").await.as_str().unwrap().parse().unwrap();
    assert!(grabs > 20, "the ad did try: {grabs}");

    // A form that moves the focus itself keeps doing so (a one-time code).
    rig.frame_js(&fid, "(() => { for (const n of [0, 1, 2, 3]) { const i = document.createElement('input'); i.id = 'otp' + n; \
i.maxLength = 1; i.style.cssText = 'position:absolute;top:140px;width:20px;left:' + (220 + 30 * n) + 'px'; \
i.addEventListener('input', () => { const x = document.getElementById('otp' + (n + 1)); if (i.value && x) x.focus(); }); \
document.body.appendChild(i); } })()")
        .await;
    let p = json!({"frame_id": fid, "selector": "#otp0", "text": "4711"});
    input::frame_act(&rig.ctx(), "input", p.as_object().unwrap()).await.unwrap();
    assert_eq!(
        read("[0, 1, 2, 3].map((n) => document.getElementById('otp' + n).value).join('-')").await,
        "4-7-1-1"
    );
    assert_eq!(read("document.documentElement.dataset.stolen").await, "0");

    // The guard ends with the key: the ad has the focus again afterwards.
    assert!(wait_until(Duration::from_secs(5), || async {
        read("document.activeElement.id").await == "ad"
    })
    .await);
    rig.shutdown().await;
}
