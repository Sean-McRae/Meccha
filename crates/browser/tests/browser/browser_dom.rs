//! The dom package (indexed DOM, GET /state) against real headless Chromium and local
//! fixture servers (the contract fixtures in tests/fixtures/browser). Mirrors
//! The contract's test_clickable_divs, test_custom_control_indexing,
//! test_index_targets, test_oopif_index, test_state_lite, test_state_title,
//! test_tampered_geometry, test_overlays and test_softblock_detect, with
//! clicks by index made the way the product makes them (`dispatch_single`). Every test skips with a printed reason when
//! no Chrome is found; nothing talks to anything but 127.0.0.1.

use crate::chrome;
use meccha_browser::control::{act::dispatch_single, wire_packages, Wiring};
use meccha_browser::dom::selector_map::DomState;
use meccha_browser::dom::page_index::frame_world;
use meccha_browser::{DaemonState, LaunchConfig, Page, Request, Router};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const BASE: u64 = 100_000;
const MARKER: &str = "[cross-origin frame contents";


fn config(chrome: &Path, data: &Path) -> LaunchConfig {
    let mut cfg = LaunchConfig {
        chrome_path: Some(chrome.to_path_buf()),
        headless: Some(true),
        data_dir: data.to_path_buf(),
        extensions: false,
        ..LaunchConfig::default()
    };
    // Two registrable domains, so Chrome isolates the child (the contract conftest).
    cfg.extra_args
        .push("--host-resolver-rules=MAP oopif-a.test 127.0.0.1, MAP oopif-b.test 127.0.0.1".into());
    cfg
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/browser")
}

/// Serves tests/fixtures/browser (one task per connection).
async fn fixture_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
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
                let path = path.split('?').next().unwrap_or("/").trim_start_matches('/').to_string();
                let file = fixtures().join(&path);
                let ok = !path.contains("..") && !path.is_empty() && file.is_file();
                let (status, ctype, body) = if ok {
                    let ctype = if path.ends_with(".json") {
                        "application/json"
                    } else {
                        "text/html; charset=utf-8"
                    };
                    ("200 OK", ctype, std::fs::read(&file).unwrap())
                } else {
                    ("404 Not Found", "text/plain", b"nope".to_vec())
                };
                let mut resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .into_bytes();
                resp.extend_from_slice(&body);
                let _ = sock.write_all(&resp).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    port
}

struct Rig {
    st: Arc<DaemonState>,
    router: Router,
    page: Page,
    _data: tempfile::TempDir,
}

impl Rig {
    async fn new(chrome: &Path, engine_cross_origin: bool) -> Rig {
        let data = tempfile::tempdir().unwrap();
        let mut cfg = config(chrome, data.path());
        cfg.engine_cross_origin = engine_cross_origin;
        let st = DaemonState::for_config(cfg);
        let page = st.browser.first_page().await.unwrap();
        let inst = page.instance().clone();
        inst.set_focus(page.target_id());
        st.session.lock().unwrap().instance = Some(inst);
        let mut router = Router::with_stubs();
        meccha_browser::dom::register(&mut router);
        wire_packages(&st.ext::<Wiring>());
        Rig {
            st,
            router,
            page,
            _data: data,
        }
    }

    async fn goto(&self, url: &str) {
        self.page.navigate(url).await.unwrap();
    }

    async fn state_q(&self, query: &[(&str, &str)]) -> Value {
        let mut req = Request::get("/state");
        for (k, v) in query {
            req = req.with_query(k, v);
        }
        let resp = self.router.dispatch(self.st.clone(), req).await;
        assert_eq!(resp.status, 200, "{:?}", resp.json_value());
        resp.json_value().unwrap().clone()
    }

    async fn state(&self) -> Value {
        self.state_q(&[]).await
    }

    async fn lite(&self) -> Value {
        self.state_q(&[("lite", "1")]).await
    }

    async fn js(&self, code: &str) -> Value {
        self.page.evaluate(code).await.unwrap()
    }

    async fn js_in(&self, sid: &str, code: &str) -> Value {
        let r = self
            .page
            .cdp()
            .send(
                "Runtime.evaluate",
                json!({"expression": code, "returnByValue": true}),
                Some(sid),
            )
            .await
            .unwrap();
        r["result"]["value"].clone()
    }

    async fn click_at(&self, x: f64, y: f64) {
        let sid = self.page.session_id().to_string();
        for (kind, buttons) in [("mouseMoved", 0), ("mousePressed", 1), ("mouseReleased", 0)] {
            let mut p = json!({"type": kind, "x": x, "y": y, "button": "left", "buttons": buttons});
            if kind != "mouseMoved" {
                p["clickCount"] = json!(1);
            } else {
                p["button"] = json!("none");
            }
            self.page
                .cdp()
                .send("Input.dispatchMouseEvent", p, Some(&sid))
                .await
                .unwrap();
        }
    }

    /// The viewport center of an index: an engine node's box model (plus
    /// its frame owner's offset inside an OOPIF), or a synthetic entry's
    /// selector box in its frame.
    async fn center_of(&self, index: u64) -> (f64, f64) {
        let dom = self.st.ext::<DomState>();
        let cdp = self.page.cdp();
        let main = self.page.session_id().to_string();
        let owner_offset = |frame_id: String| async move {
            let o = cdp
                .send("DOM.getFrameOwner", json!({"frameId": frame_id}), Some(&main))
                .await
                .unwrap();
            let b = cdp
                .send("DOM.getBoxModel", json!({"backendNodeId": o["backendNodeId"]}), Some(&main))
                .await
                .unwrap();
            let q = &b["model"]["content"];
            (q[0].as_f64().unwrap(), q[1].as_f64().unwrap())
        };
        if index >= BASE {
            let e = dom.frame_index().get(&index).cloned().expect("synthetic index published");
            if e.main {
                let b = e.box_.unwrap();
                return (b[0], b[1]);
            }
            let inst = self.page.instance().clone();
            let (sid, ctx) = frame_world(&inst, &dom, self.page.session_id(), &e.frame_id, "frames-test")
                .await
                .unwrap();
            let code = format!(
                "JSON.stringify(document.querySelector({}).getBoundingClientRect())",
                serde_json::to_string(&e.selector).unwrap()
            );
            let r = cdp
                .send(
                    "Runtime.evaluate",
                    json!({"expression": code, "contextId": ctx, "returnByValue": true}),
                    Some(&sid),
                )
                .await
                .unwrap();
            let rect: Value = serde_json::from_str(r["result"]["value"].as_str().unwrap()).unwrap();
            let (ox, oy) = owner_offset(e.frame_id.clone()).await;
            return (
                ox + rect["x"].as_f64().unwrap() + rect["width"].as_f64().unwrap() / 2.0,
                oy + rect["y"].as_f64().unwrap() + rect["height"].as_f64().unwrap() / 2.0,
            );
        }
        let (tree, i) = dom.node_for_index(index).expect("engine index in the selector map");
        let n = tree.node(i);
        let sid = n.session_id.clone().unwrap();
        let _ = cdp
            .send(
                "DOM.scrollIntoViewIfNeeded",
                json!({"backendNodeId": n.backend_node_id}),
                Some(&sid),
            )
            .await;
        let b = cdp
            .send("DOM.getBoxModel", json!({"backendNodeId": n.backend_node_id}), Some(&sid))
            .await
            .unwrap();
        let q: Vec<f64> = b["model"]["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        let (mut cx, mut cy) = ((q[0] + q[2] + q[4] + q[6]) / 4.0, (q[1] + q[3] + q[5] + q[7]) / 4.0);
        if sid != self.page.session_id() {
            let (ox, oy) = owner_offset(n.target_id.clone()).await;
            cx += ox;
            cy += oy;
        }
        (cx, cy)
    }

    async fn click_index(&self, index: u64) {
        self.act("mouse_click", json!({"index": index})).await;
    }

    /// One action, as the model's own call makes it.
    async fn act_raw(&self, name: &str, params: Value) -> (u16, Value) {
        dispatch_single(self.st.clone(), name.into(), params, 30.0).await
    }

    async fn act(&self, name: &str, params: Value) -> Value {
        let (status, body) = self.act_raw(name, params.clone()).await;
        assert!(status == 200 && body["ok"] == true && body["error"].is_null(), "{name} {params}: {status} {body}");
        body
    }

    async fn shutdown(self) {
        self.st.browser.shutdown().await.unwrap();
    }
}

/// `find_index`: the first `[digits]` on the first line
/// containing `needle` (case-insensitive).
fn find_index(dom: &str, needle: &str) -> Option<u64> {
    let needle = needle.to_lowercase();
    for line in dom.lines() {
        if line.to_lowercase().contains(&needle) {
            if let Some(i) = line.find('[') {
                if let Some(j) = line[i..].find(']') {
                    let digits = &line[i + 1..i + j];
                    if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
                        return digits.parse().ok();
                    }
                }
            }
        }
    }
    None
}

async fn eventually<F, Fut>(secs: u64, mut f: F) -> Value
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<Value>>,
{
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(v) = f().await {
            return v;
        }
        assert!(Instant::now() < deadline, "condition not met within {secs}s");
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn state_title_and_response_shape() {
    let Some(chrome) = chrome() else { return };
    let port = fixture_server().await;
    let rig = Rig::new(&chrome, true).await;
    rig.goto(&format!("http://127.0.0.1:{port}/normal.html")).await;
    let st = rig.state().await;
    let keys: Vec<&str> = st.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "url",
            "title",
            "dom_truncated",
            "dom",
            "cross_origin_frames",
            "synthetic_index_base",
            "tab_lost",
            "browser_dead",
            "memory_keys",
            "pending_dialog",
            "last_dialog",
            "loop",
            "soft_block_suspected",
            "diagnostics"
        ]
    );
    assert_eq!(st["title"], "normal page", "{st}");
    assert_eq!(st["synthetic_index_base"], 100000);
    assert_eq!(st["loop"], json!({"longest_identical_run": 0, "repeating_cycle": null}));
    rig.goto(&format!("http://127.0.0.1:{port}/focus.html")).await;
    let st = rig.state().await;
    assert_eq!(st["title"], "focus", "{st}");
    assert_eq!(st["url"], format!("http://127.0.0.1:{port}/focus.html"));
    // The observer note piggybacks once.
    {
        let mut n = rig.st.observer_note.lock().unwrap();
        n.text = Some("hello".into());
        n.ts = Some(1.5);
    }
    let st = rig.state().await;
    assert_eq!(st["observer_note"], json!({"text": "hello", "ts": 1.5}));
    assert!(rig.state().await.get("observer_note").is_none());
    rig.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn index_targets_custom_controls_and_tampered_geometry() {
    let Some(chrome) = chrome() else { return };
    let port = fixture_server().await;
    let rig = Rig::new(&chrome, true).await;
    rig.goto(&format!("http://127.0.0.1:{port}/widget.html")).await;
    let _ = eventually(30, || async {
        rig.js("!!window.__mecchaShadowReady").await.as_bool().unwrap_or(false).then_some(Value::Null)
    })
    .await;
    rig.js("window.__meccha.length = 0").await;
    let dom = rig.state().await["dom"].as_str().unwrap().to_string();
    eprintln!("widget dom:\n{dom}");
    // test_index_targets: plain-btn and target-btn by index, trusted, inside.
    for (needle, target, sel) in [("plain-btn", "plain", "#plain-btn"), ("target-btn", "target", "#target-btn")] {
        let idx = find_index(&dom, needle).unwrap_or_else(|| panic!("{needle} not indexed"));
        assert!(idx < BASE);
        rig.click_index(idx).await;
        let evs = rig
            .js(&format!(
                "JSON.stringify(window.__meccha.filter(e => e.target === '{target}' && e.type === 'mousedown'))"
            ))
            .await;
        let evs: Vec<Value> = serde_json::from_str(evs.as_str().unwrap()).unwrap();
        assert_eq!(evs.len(), 1, "{evs:?}");
        assert_eq!(evs[0]["isTrusted"], true);
        let rect: Value = serde_json::from_str(
            rig.js(&format!("JSON.stringify(document.querySelector('{sel}').getBoundingClientRect())"))
                .await
                .as_str()
                .unwrap(),
        )
        .unwrap();
        let (x, y) = (evs[0]["clientX"].as_f64().unwrap(), evs[0]["clientY"].as_f64().unwrap());
        assert!(rect["left"].as_f64().unwrap() <= x && x <= rect["right"].as_f64().unwrap());
        assert!(rect["top"].as_f64().unwrap() <= y && y <= rect["bottom"].as_f64().unwrap());
    }
    // The closed-shadow-root same-origin iframe's button is indexed too.
    assert!(find_index(&dom, "SHADOW BUTTON").is_some() || dom.contains("shadow-btn"), "{dom}");
    // test_custom_control_indexing: the cursor:pointer span with a click
    // listener is indexed and a click by index fires its listener.
    let idx = find_index(&dom, "fake-btn").expect("fake-btn indexed");
    rig.click_index(idx).await;
    assert_eq!(rig.js("window.__mecchaFakeBtnClicked === true").await, json!(true));

    // test_tampered_geometry: a poisoned getBoundingClientRect changes nothing.
    rig.goto(&format!("http://127.0.0.1:{port}/tampered.html")).await;
    let st = rig.state().await;
    let dom = st["dom"].as_str().unwrap();
    assert!(dom.contains("TAMPERED BUTTON"), "{dom}");
    let idx = find_index(dom, "plain-btn").expect("plain-btn indexed");
    let (cx, cy) = rig.center_of(idx).await;
    assert!((cx - 160.0).abs() <= 2.0 && (cy - 150.0).abs() <= 2.0, "({cx},{cy})");
    let (tree, i) = rig.st.ext::<DomState>().node_for_index(idx).unwrap();
    let b = tree.node(i).bounds().unwrap();
    assert!((b.x - 60.0).abs() <= 1.0 && (b.y - 120.0).abs() <= 1.0 && b.width > 0.0 && b.height > 0.0);
    rig.click_index(idx).await;
    let evs = rig
        .js("JSON.stringify(window.__meccha.filter(e => e.type === 'click' && e.target === 'plain-btn'))")
        .await;
    let evs: Vec<Value> = serde_json::from_str(evs.as_str().unwrap()).unwrap();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0]["isTrusted"], true);
    rig.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clickable_divs_get_pointer_pass_indices() {
    let Some(chrome) = chrome() else { return };
    let port = fixture_server().await;
    let rig = Rig::new(&chrome, true).await;
    rig.goto(&format!("http://127.0.0.1:{port}/clickable_divs.html")).await;
    // Lite: tiles via pointer|onclick at 80x80, the holder via pointer, no
    // label, no inner span.
    let d = rig.lite().await;
    let els = d["elements"].as_array().unwrap();
    for t in ["t1", "t2", "t3"] {
        let e = els.iter().find(|e| e["id"] == t).unwrap_or_else(|| panic!("{t} missing: {els:?}"));
        assert!(e["via"] == "pointer" || e["via"] == "onclick", "{e}");
        assert_eq!((e["w"].as_i64(), e["h"].as_i64()), (Some(80), Some(80)));
    }
    let holder = els.iter().find(|e| e["id"] == "holder").expect("holder listed");
    assert_eq!(holder["via"], "pointer");
    assert!(!els.iter().any(|e| e["id"] == "label"));
    assert!(!els.iter().any(|e| e["tag"] == "span"));
    // Full: t2 has a synthetic index unless the engine indexed it itself,
    // and a click by index lands trusted on it.
    let st = rig.state().await;
    let dom = st["dom"].as_str().unwrap();
    eprintln!("clickable_divs dom:\n{dom}");
    let re_line = dom
        .lines()
        .find(|l| l.contains("<div id=t2 via="))
        .map(str::to_string);
    let idx = match re_line {
        Some(l) => {
            let idx = find_index(&l, "t2").unwrap();
            assert!(idx >= BASE, "{l}");
            assert!(l.contains("via=pointer") || l.contains("via=onclick"), "{l}");
            idx
        }
        None => find_index(dom, "id=t2").expect("t2 indexed somewhere"),
    };
    rig.click_index(idx).await;
    let evs = rig.js("JSON.stringify(window.__meccha)").await;
    let evs: Vec<Value> = serde_json::from_str(evs.as_str().unwrap()).unwrap();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0]["target"], "t2");
    assert_eq!(evs[0]["isTrusted"], true);
    assert!(!dom.contains("id=label"), "{dom}");
    rig.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn state_lite_boxes_overlays_and_poisoning() {
    let Some(chrome) = chrome() else { return };
    let port = fixture_server().await;
    let rig = Rig::new(&chrome, true).await;
    rig.goto(&format!("http://127.0.0.1:{port}/widget.html")).await;
    let t = Instant::now();
    let d = rig.lite().await;
    let wall = t.elapsed();
    let keys: Vec<&str> = d.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        ["url", "title", "scroll", "viewport", "nodes", "elements", "overlays", "ms", "frames", "ok", "lite", "count", "note"]
    );
    assert!(d["ok"] == true && d["lite"] == true && d["count"].as_u64().unwrap() >= 1);
    assert!(d["url"].as_str().unwrap().ends_with("widget.html"));
    // Its steps are bounded; none waited out the 60 s command timeout.
    assert!(wall < Duration::from_secs(30), "{wall:?}");
    let btn = d["elements"].as_array().unwrap().iter().find(|e| e["tag"] == "button").unwrap().clone();
    let real: Value = serde_json::from_str(
        rig.js("JSON.stringify(document.querySelector('button').getBoundingClientRect())")
            .await
            .as_str()
            .unwrap(),
    )
    .unwrap();
    let f = |v: &Value| v.as_f64().unwrap();
    assert!((f(&btn["x"]) - f(&real["x"])).abs() <= 1.0 && (f(&btn["y"]) - f(&real["y"])).abs() <= 1.0);
    assert!((f(&btn["cx"]) - (f(&real["x"]) + f(&real["width"]) / 2.0)).abs() <= 1.0);
    let hit = rig
        .js(&format!("document.elementFromPoint({}, {}).tagName", btn["cx"], btn["cy"]))
        .await;
    assert_eq!(hit, "BUTTON");
    assert_eq!(rig.js(
        "Element.prototype.getBoundingClientRect = function(){ return {x:0,y:0,width:0,height:0,top:0,left:0,right:0,bottom:0}; }; 'poisoned'"
    ).await, "poisoned");
    let d2 = rig.lite().await;
    let after = d2["elements"].as_array().unwrap().iter().find(|e| e["tag"] == "button").unwrap().clone();
    for k in ["x", "y", "w", "h"] {
        assert_eq!(after[k], btn[k]);
    }

    // test_overlays.
    rig.goto(&format!("http://127.0.0.1:{port}/modal.html")).await;
    let d = rig.lite().await;
    assert_eq!(d["overlays"], json!([]), "{d}");
    let lose = d["elements"].as_array().unwrap().iter().find(|e| e["id"] == "lose").unwrap().clone();
    rig.click_at(f(&lose["cx"]), f(&lose["cy"])).await;
    let d = rig.lite().await;
    let overlays = d["overlays"].as_array().unwrap();
    assert!(!overlays.is_empty(), "{d}");
    let modal = overlays
        .iter()
        .find(|o| o["role"] == "dialog" || o["text"].as_str().unwrap_or("").contains("SULKY"))
        .expect("modal overlay");
    assert!(modal["text"].as_str().unwrap().contains("the word was SULKY"));
    assert!(overlays.iter().any(|o| o["covers"].as_f64().unwrap() >= 0.9), "{overlays:?}");
    let again = d["elements"].as_array().unwrap().iter().find(|e| e["id"] == "again").expect("again listed").clone();
    rig.click_at(f(&again["cx"]), f(&again["cy"])).await;
    assert_eq!(rig.lite().await["overlays"], json!([]));
    rig.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn softblock_detect() {
    let Some(chrome) = chrome() else { return };
    let port = fixture_server().await;
    let rig = Rig::new(&chrome, true).await;
    rig.goto(&format!("http://127.0.0.1:{port}/softblock.html")).await;
    let st = eventually(15, || async {
        let st = rig.state().await;
        (st["soft_block_suspected"] == true).then_some(st)
    })
    .await;
    let d = &st["diagnostics"];
    assert!(d["failed_api_calls"].as_i64().unwrap() >= 1, "{d}");
    assert!(d["skeleton_count"].as_i64().unwrap() >= 1, "{d}");
    assert_eq!(d["ready_state"], "complete");
    rig.goto(&format!("http://127.0.0.1:{port}/normal.html")).await;
    let _ = eventually(10, || async {
        (rig.js("document.getElementById('result').textContent").await == "hello").then_some(Value::Null)
    })
    .await;
    let st = rig.state().await;
    assert_eq!(st["soft_block_suspected"], false, "{st}");
    rig.shutdown().await;
}

async fn load_child(rig: &Rig, parent: &str, child: &str) -> Value {
    rig.goto(&format!("{parent}/frames.html?child={child}/frame_child.html")).await;
    eventually(15, || async {
        let st = rig.state().await;
        st["dom"].as_str().unwrap().contains("Child Button").then_some(st)
    })
    .await
}

/// What the child heard of the mouse, in order. The product's click is over
/// when the frame has got it, so there is nothing to wait for.
async fn child_mouse(rig: &Rig) -> Vec<Value> {
    let inst = rig.page.instance().clone();
    let t = inst
        .targets()
        .into_iter()
        .find(|t| t.kind == "iframe" && t.url.contains("frame_child.html"))
        .expect("child frame target");
    let sid = inst.session_for_target(&t.target_id).unwrap();
    let raw = rig.js_in(&sid, "document.getElementById('xlog').textContent").await;
    let evs: Vec<Value> = serde_json::from_str(raw.as_str().filter(|s| !s.is_empty()).unwrap_or("[]")).unwrap();
    evs.into_iter().filter(|e| matches!(e["type"].as_str(), Some("mousedown" | "mouseup" | "click"))).collect()
}

/// Exactly one whole trusted click, on the child's button.
async fn assert_one_click(rig: &Rig, what: &str) {
    // A second one would come late.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let evs = child_mouse(rig).await;
    let kinds: Vec<&str> = evs.iter().filter_map(|e| e["type"].as_str()).collect();
    assert_eq!(kinds, ["mousedown", "mouseup", "click"], "{what}: {evs:?}");
    for e in &evs {
        assert_eq!(e["isTrusted"], true, "{what}: {e}");
        let (x, y) = (e["x"].as_f64().unwrap(), e["y"].as_f64().unwrap());
        assert!((x - 80.0).abs() <= 2.0 && (y - 40.0).abs() <= 2.0, "{what}: not the middle of the button: {e}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oopif_index_engine_side() {
    let Some(chrome) = chrome() else { return };
    let port = fixture_server().await;
    let other = fixture_server().await;
    let rig = Rig::new(&chrome, true).await;
    let parent = format!("http://oopif-a.test:{port}");
    let child = format!("http://oopif-b.test:{port}");
    let _ = load_child(&rig, &parent, &child).await;
    let st = eventually(15, || async {
        let st = rig.state().await;
        st["cross_origin_frames"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["engine_indexed"] == true)
            .then_some(st)
    })
    .await;
    let dom = st["dom"].as_str().unwrap();
    eprintln!("oopif engine dom:\n{dom}\nframes: {}", st["cross_origin_frames"]);
    assert!(!dom.contains(MARKER), "engine-indexed OOPIF was duplicated synthetically");
    let idx = find_index(dom, "id=btn").expect("btn indexed");
    assert!(idx < BASE);
    rig.click_index(idx).await;
    assert_one_click(&rig, "mouse_click").await;

    // The element click, as the first one on a new page too.
    let dom = load_child(&rig, &parent, &child).await["dom"].as_str().unwrap().to_string();
    rig.act("click", json!({"index": find_index(&dom, "id=btn").unwrap()})).await;
    assert_one_click(&rig, "click").await;

    // Same-site (127.0.0.1, another port): the engine indexes the child.
    rig.goto(&format!(
        "http://127.0.0.1:{port}/frames.html?child=http://127.0.0.1:{other}/frame_child.html"
    ))
    .await;
    let st = eventually(15, || async {
        let st = rig.state().await;
        st["dom"].as_str().unwrap().contains("Child Button").then_some(st)
    })
    .await;
    let dom = st["dom"].as_str().unwrap();
    assert!(!dom.contains(MARKER), "{dom}");
    assert!(
        st["cross_origin_frames"].as_array().unwrap().iter().any(|f| f["engine_indexed"] == true),
        "{}",
        st["cross_origin_frames"]
    );
    rig.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oopif_index_synthetic_fallback() {
    let Some(chrome) = chrome() else { return };
    let port = fixture_server().await;
    let rig = Rig::new(&chrome, false).await;
    let parent = format!("http://oopif-a.test:{port}");
    let child = format!("http://oopif-b.test:{port}");
    let st = load_child(&rig, &parent, &child).await;
    let dom = st["dom"].as_str().unwrap().to_string();
    eprintln!("oopif synthetic dom:\n{dom}\nframes: {}", st["cross_origin_frames"]);
    assert!(dom.contains(MARKER), "synthetic section header missing");
    let btn = find_index(&dom, "id=btn").unwrap();
    let inp = find_index(&dom, "id=inp").unwrap();
    assert!(btn >= BASE && inp >= BASE && inp != btn, "{btn} {inp}");
    let frames = st["cross_origin_frames"].as_array().unwrap();
    let f = frames.iter().find(|f| f["url"].as_str().unwrap().contains("frame_child")).unwrap();
    assert!(f["indexed"].as_u64().unwrap() >= 2, "{f}");
    // The synthetic box is viewport space (frame at 50,50 + button at 20,20).
    let (cx, cy) = rig.center_of(btn).await;
    assert!((cx - 132.0).abs() <= 4.0 && (cy - 92.0).abs() <= 4.0, "({cx},{cy})");
    rig.click_index(btn).await;
    assert_one_click(&rig, "mouse_click").await;
    // Deterministic: the same page indexes the same way.
    let again = rig.state().await;
    assert_eq!(find_index(again["dom"].as_str().unwrap(), "id=btn"), Some(btn));
    // The element click, as the first one on a new page too.
    let dom = load_child(&rig, &parent, &child).await["dom"].as_str().unwrap().to_string();
    rig.act("click", json!({"index": find_index(&dom, "id=btn").unwrap()})).await;
    assert_one_click(&rig, "click").await;
    // Stale after navigation: the table is republished without it.
    rig.goto(&format!("http://127.0.0.1:{port}/normal.html")).await;
    let _ = rig.state().await;
    assert!(!rig.st.ext::<DomState>().frame_index().contains_key(&btn));
    rig.shutdown().await;
}

/// Chrome sends the mouse where a frame of another site was when it last drew
/// the page. The product waits until the frame is really there, presses once,
/// and says so when the element cannot be reached.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_click_in_a_frame_that_moves_arrives_once() {
    let Some(chrome) = chrome() else { return };
    let port = fixture_server().await;
    let rig = Rig::new(&chrome, true).await;
    let (parent, child) = (format!("http://oopif-a.test:{port}"), format!("http://oopif-b.test:{port}"));
    let load = || async {
        let st = load_child(&rig, &parent, &child).await;
        find_index(st["dom"].as_str().unwrap(), "id=btn").expect("btn indexed")
    };
    // A jump just before the click, and one on each frame while the mouse is on its way.
    let jump = "document.getElementById('f').style.left = '500px'";
    let slide = "(() => { const f = document.getElementById('f'); let n = 0; \
        const i = setInterval(() => { f.style.left = 50 + ++n * 40 + 'px'; if (n >= 12) clearInterval(i); }, 40); })()";
    for (how, move_it) in [("jump", jump), ("slide", slide)] {
        for action in ["mouse_click", "click"] {
            let idx = load().await;
            // Drawn and known at its old place.
            tokio::time::sleep(Duration::from_millis(1000)).await;
            rig.act("mouse_move", json!({"x": 700, "y": 400})).await;
            rig.js(move_it).await;
            rig.act(action, json!({"index": idx})).await;
            assert_one_click(&rig, &format!("{how}, {action}")).await;
        }
    }
    // Press and hold, and a drag inside the frame, as the first thing on a new page.
    let idx = load().await;
    rig.act("mouse_hold", json!({"index": idx, "seconds": 0.2})).await;
    assert_one_click(&rig, "hold").await;
    let idx = load().await;
    rig.act("mouse_drag", json!({"index1": idx, "x2": 132, "y2": 160, "straight": true})).await;
    let kinds: Vec<Value> = child_mouse(&rig).await.iter().map(|e| e["type"].clone()).collect();
    assert!(kinds.starts_with(&[json!("mousedown"), json!("mouseup")]), "{kinds:?}");

    // Something the page has just laid over the frame: a click at the point
    // and one on it by index are its own, a click on the element below says
    // why it is not made.
    let cover = "(() => { const c = document.createElement('button'); c.id = 'cover'; c.textContent = 'Accept'; \
         window.__cover = 0; c.onclick = () => window.__cover++; \
         c.style.cssText = 'position:fixed;left:40px;top:40px;width:450px;height:240px;z-index:9'; document.body.appendChild(c); })()";
    for by in ["point", "click", "mouse_click"] {
        let idx = load().await;
        tokio::time::sleep(Duration::from_millis(1000)).await;
        rig.js(cover).await;
        if by == "point" {
            rig.act("mouse_click", json!({"x": 132, "y": 92})).await;
        } else {
            let st = rig.state().await;
            // Off the picture and on again, so that it is new to Chrome once more.
            rig.js("document.getElementById('cover').style.display = 'none'").await;
            tokio::time::sleep(Duration::from_millis(500)).await;
            rig.js("document.getElementById('cover').style.display = ''").await;
            rig.act(by, json!({"index": find_index(st["dom"].as_str().unwrap(), "id=cover").expect("cover indexed")})).await;
        }
        assert_eq!(rig.js("window.__cover").await, 1, "{by}");
        let (_, r) = rig.act_raw("mouse_click", json!({"index": idx})).await;
        let e = r["error"].as_str().unwrap_or_default();
        assert!(e.contains("nothing was pressed") && e.contains("covered"), "{by}: {r}");
        assert_eq!(rig.js("window.__cover").await, 1, "{by}");
        assert_eq!(child_mouse(&rig).await, Vec::<Value>::new(), "{by}");
    }
    rig.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deep_dom_survives_the_json_depth_limit() {
    let Some(chrome) = chrome() else { return };
    let port = fixture_server().await;
    let rig = Rig::new(&chrome, true).await;
    let nest = |n: usize| {
        format!(
            "(() => {{ document.getElementById('deep')?.remove(); let n = document.createElement('div'); n.id = 'deep'; \
              document.body.appendChild(n); for (let i = 1; i < {n}; i++) {{ const d = document.createElement('div'); n.appendChild(d); n = d; }} \
              const b = document.createElement('button'); b.id = 'deep-btn'; b.textContent = 'DEEP'; n.appendChild(b); return 1; }})()"
        )
    };
    rig.goto(&format!("http://127.0.0.1:{port}/normal.html")).await;
    // 100 levels: past serde_json's default 128-deep frame limit (the reply
    // nests ~2 levels per element), within Chrome's own encoder limit.
    rig.js(&nest(100)).await;
    let st = rig.state().await;
    let dom = st["dom"].as_str().unwrap();
    assert!(find_index(dom, "deep-btn").is_some(), "{dom}");
    // What Chrome itself does with a deeper document (recorded, not asserted).
    for depth in [140, 160, 300] {
        rig.js(&nest(depth)).await;
        let r = rig
            .page
            .cdp()
            .send("DOM.getDocument", json!({"depth": -1, "pierce": true}), Some(rig.page.session_id()))
            .await;
        eprintln!(
            "OPEN-ITEM getDocument at {depth} nested divs: {}",
            match &r {
                Ok(_) => "ok".to_string(),
                Err(e) => e.to_string(),
            }
        );
    }
    rig.shutdown().await;
}

/// `[123]` -> `[N]` so engine indices (backend node ids) compare.
fn normalize_indices(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('[') {
        out.push_str(&rest[..=i]);
        rest = &rest[i + 1..];
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        if digits > 0 && rest[digits..].starts_with(']') {
            out.push('N');
            rest = &rest[digits..];
        }
    }
    out.push_str(rest);
    out
}

/// A worked example against real Chrome (the second /state,
/// so a previous state knows every id). Two settled differences from the
/// spec's text: Chrome reports user-agent shadow roots for input and
/// select under `DOM.getDocument(pierce)`, so those lines carry
/// `|SHADOW(open)|` (their UA content has no layout snapshot and is
/// optimized away, so no `Open Shadow` block follows); and the logo `<a>`
/// is an inline-block sized by its image so the image is >= 99% contained
/// (an inline `<a>`'s line box does not contain a broken image).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serializer_worked_example_golden() {
    let Some(chrome) = chrome() else { return };
    let port = fixture_server().await;
    let rig = Rig::new(&chrome, true).await;
    rig.goto(&format!("http://127.0.0.1:{port}/wp1_worked_example.html")).await;
    let first = rig.state().await;
    let second = rig.state().await;
    let dom = second["dom"].as_str().unwrap();
    eprintln!("first:\n{}\nsecond:\n{dom}", first["dom"].as_str().unwrap());
    let expected = "[7]<a id=logo image_alt=Acme image_src=logo.png />
[9]<button aria-label=Open menu expanded=false />
\tMenu
Search
|SHADOW(open)|[12]<input id=q name=q type=search placeholder=Search products />
|SHADOW(open)|[13]<input type=date name=dob format=YYYY-MM-DD placeholder=YYYY-MM-DD />
|SHADOW(open)|*[14]<select name=size expanded=false compound_components=(name=Dropdown Toggle,role=button),(name=Options,role=listbox,count=3,options=Small|Medium|Large) />
|scroll element[20]<div id=list /> (0.0 pages above, 2.0 pages below)
\tItem one
\tItem two
|scroll element[25]<iframe /> (scroll)
\t[31]<a />
\t\tInner link";
    assert_eq!(normalize_indices(dom), normalize_indices(expected));
    // Open item: which `<html>` elements carry a CDP `frameId` (that decides
    // which frames' scroll offsets the visibility walk subtracts).
    let map = rig.st.ext::<DomState>().selector_map().unwrap();
    let html: Vec<(Option<String>, Option<String>)> = map
        .tree
        .nodes
        .iter()
        .filter(|n| n.tag == "html")
        .map(|n| (n.frame_id.clone(), n.parent.map(|p| map.tree.node(p).node_name.clone())))
        .collect();
    eprintln!("OPEN-ITEM html frameId: {html:?}");
    rig.shutdown().await;
}
