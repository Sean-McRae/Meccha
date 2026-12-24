//! WP4 capture and vision: `/shot`, `/decode`, `/diff`, `/align` and the
//! `screenshot` action, against real headless Chromium and a local fixture
//! server (Pyris's own fixture pages, `tests/fixtures/browser/`). Mirrors
//! Pyris's test_shot_blank, test_shot_frame_fed, test_shot_marks,
//! test_shot_quality, test_align and test_visual_stagnation, plus new tests
//! for /decode and /diff (Pyris has none). Browser tests skip (pass with a
//! printed reason) when no Chrome is found; /diff and /align need no
//! browser. Nothing here talks to anything but 127.0.0.1.

use futures_util::future::BoxFuture;
use meccha::browser::capture::img::{self, Pixels, PngLevel};
use meccha::browser::capture::{self, shot::ScreenshotAction, CaptureLinks};
use meccha::browser::cdp::decode_base64_field;
use meccha::browser::traits::{FakeIndex, Frame};
use meccha::browser::{
    Action, ActionCtx, Browser, DaemonState, EnhancedNode, EventFilter, FrameSource, IndexSource, LaunchConfig, Page,
    Request, Response, Router,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn chrome() -> Option<PathBuf> {
    match meccha::browser::find_chrome(None) {
        Ok(p) => Some(p),
        Err(e) => {
            eprintln!("SKIP: no Chrome available for browser tests: {e}");
            None
        }
    }
}

fn config(chrome: Option<&Path>, data: &Path) -> LaunchConfig {
    LaunchConfig {
        chrome_path: chrome.map(Path::to_path_buf),
        headless: Some(true),
        data_dir: data.to_path_buf(),
        extensions: false,
        ..LaunchConfig::default()
    }
}

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/browser")
}

/// Serves `tests/fixtures/browser/<name>` plus generated pages, one task per
/// connection.
async fn fixture_server(extra: BTreeMap<String, String>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let extra = Arc::new(extra);
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let extra = extra.clone();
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
                let name = path
                    .split('?')
                    .next()
                    .unwrap_or("/")
                    .trim_start_matches('/')
                    .to_string();
                let (status, ctype, body) = if let Some(page) = extra.get(&name) {
                    ("200 OK", "text/html; charset=utf-8", page.clone().into_bytes())
                } else {
                    let file = fixtures_dir().join(&name);
                    let ctype = match file.extension().and_then(|e| e.to_str()) {
                        Some("html") => "text/html; charset=utf-8",
                        Some("json") => "application/json",
                        Some("png") => "image/png",
                        _ => "application/octet-stream",
                    };
                    match (name.contains(".."), std::fs::read(&file)) {
                        (false, Ok(b)) => ("200 OK", ctype, b),
                        _ => ("404 Not Found", "text/plain", b"not found".to_vec()),
                    }
                };
                let hdr = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(hdr.as_bytes()).await;
                let _ = sock.write_all(&body).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    format!("http://127.0.0.1:{port}")
}

// ---------------------------------------------------------------------------
// A test-only FrameSource over a real screencast (WP5's frame store stands
// in here: Pyris `_frame_capture` semantics, simplified).

/// `(id, pushed at, jpeg, metadata.deviceWidth)`.
type StoredFrame = (u64, Instant, Vec<u8>, Option<f64>);

struct LiveFrames {
    page: Page,
    latest: Mutex<Option<StoredFrame>>,
    notify: tokio::sync::Notify,
    next_id: AtomicU64,
}

impl LiveFrames {
    async fn start(page: &Page) -> Arc<Self> {
        let me = Arc::new(LiveFrames {
            page: page.clone(),
            latest: Mutex::new(None),
            notify: tokio::sync::Notify::new(),
            next_id: AtomicU64::new(1),
        });
        let mut events = page.subscribe(EventFilter::method("Page.screencastFrame"));
        let weak = Arc::downgrade(&me);
        tokio::spawn(async move {
            while let Some(ev) = events.recv().await {
                let Some(me) = weak.upgrade() else { return };
                me.page.cdp().send_detached(
                    "Page.screencastFrameAck",
                    json!({"sessionId": ev.params["sessionId"].clone()}),
                    Some(me.page.session_id()),
                );
                if let Ok(bytes) = decode_base64_field(&ev.params, "data") {
                    me.push(bytes, ev.params["metadata"]["deviceWidth"].as_f64());
                }
            }
        });
        me.arm().await;
        me
    }

    fn push(&self, bytes: Vec<u8>, device_width: Option<f64>) {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        *self.latest.lock().unwrap() = Some((id, Instant::now(), bytes, device_width));
        self.notify.notify_waiters();
    }

    async fn arm(&self) {
        let _ = self.page.send("Page.stopScreencast", json!({})).await;
        let _ = self
            .page
            .send(
                "Page.startScreencast",
                json!({"format": "jpeg", "quality": 70, "everyNthFrame": 1}),
            )
            .await;
    }

    fn age_ms(&self) -> Option<f64> {
        self.latest
            .lock()
            .unwrap()
            .as_ref()
            .map(|(_, t, _, _)| t.elapsed().as_secs_f64() * 1000.0)
    }

    fn id(&self) -> u64 {
        self.latest.lock().unwrap().as_ref().map_or(0, |l| l.0)
    }
}

impl FrameSource for LiveFrames {
    fn ensure_fresh_frame(&self, max_age_ms: Option<f64>) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let limit = max_age_ms.unwrap_or(500.0);
            if self.age_ms().is_some_and(|a| a < limit) {
                return;
            }
            let before = self.id();
            self.arm().await;
            let _ = tokio::time::timeout(Duration::from_millis(250), self.notify.notified()).await;
            if self.id() != before {
                return;
            }
            if let Ok(r) = self
                .page
                .send("Page.captureScreenshot", json!({"format": "jpeg", "quality": 70}))
                .await
            {
                if let Ok(b) = decode_base64_field(&r, "data") {
                    // Pyris reuses the previous frame's metadata.
                    let dw = self.latest.lock().unwrap().as_ref().and_then(|l| l.3);
                    self.push(b, dw);
                }
            }
        })
    }
    fn latest(&self) -> Option<Frame> {
        None
    }
    fn prev(&self, _window_ms: f64) -> Option<Frame> {
        None
    }
    fn frame_capture(&self) -> BoxFuture<'_, Option<(Vec<u8>, Value)>> {
        Box::pin(async move {
            match self.age_ms() {
                Some(a) if a <= 40.0 => {
                    let _ = tokio::time::timeout(Duration::from_millis(60), self.notify.notified()).await;
                }
                _ => self.ensure_fresh_frame(Some(40.0)).await,
            }
            let l = self.latest.lock().unwrap();
            let (id, t, bytes, dw) = l.as_ref()?;
            // Never serve a frame Chrome scaled: it must map 1:1 onto
            // viewport CSS px (Pyris `_frame_scale(img) != 1.0`).
            let width = img::open(bytes).ok()?.width as f64;
            if dw.is_some_and(|dw| dw > 0.0 && width / dw != 1.0) {
                return None;
            }
            let age = (t.elapsed().as_secs_f64() * 10000.0).round() / 10.0;
            Some((bytes.clone(), json!({"id": id, "age_ms": age, "source": "screencast"})))
        })
    }
    fn frame_interval_s(&self) -> Option<f64> {
        None
    }
    fn frame_wait_change(&self, _: f64, _: f64, _: f64, _: f64, _: f64, _: f64) -> BoxFuture<'_, Option<Value>> {
        Box::pin(async { None })
    }
}

// ---------------------------------------------------------------------------
// The daemon under test: the WP4 routes over one live tab.

struct Daemon {
    browser: Arc<Browser>,
    state: Arc<DaemonState>,
    router: Router,
    page: Page,
    base: String,
    _data: tempfile::TempDir,
}

impl Daemon {
    async fn start(chrome: &Path, extra: BTreeMap<String, String>) -> Daemon {
        let data = tempfile::tempdir().unwrap();
        let browser = Browser::new(config(Some(chrome), data.path()));
        let page = browser.first_page().await.unwrap();
        let state = DaemonState::new(browser.clone());
        state.session.lock().unwrap().instance = Some(page.instance().clone());
        let mut router = Router::with_stubs();
        capture::register(&mut router);
        Daemon {
            browser,
            state,
            router,
            page,
            base: fixture_server(extra).await,
            _data: data,
        }
    }

    async fn goto(&self, name: &str) {
        let nav = self.page.navigate(&format!("{}/{name}", self.base)).await.unwrap();
        assert!(nav.loaded, "{nav:?}");
    }

    async fn js(&self, expr: &str) -> Value {
        self.page.evaluate(expr).await.unwrap()
    }

    async fn get(&self, path: &str, q: &[(&str, &str)]) -> (u16, Value) {
        let mut req = Request::get(path);
        for (k, v) in q {
            req = req.with_query(k, v);
        }
        let resp: Response = self.router.dispatch(self.state.clone(), req).await;
        (resp.status, resp.json_value().cloned().unwrap_or(Value::Null))
    }

    async fn shot(&self, q: &[(&str, &str)]) -> Value {
        let (status, body) = self.get("/shot", q).await;
        assert_eq!(status, 200, "{body}");
        body
    }

    fn link(&self, index: Option<Arc<dyn IndexSource>>, frames: Option<Arc<dyn FrameSource>>) {
        capture::link(
            &self.state,
            CaptureLinks {
                index,
                frames,
                resolver: None,
                project_dir: None,
            },
        );
    }

    async fn stop(self) {
        self.browser.shutdown().await.unwrap();
    }
}

fn open(path: &str) -> img::Opened {
    img::open_path(Path::new(path)).unwrap()
}

fn avg_rgb(p: &Pixels) -> [f64; 3] {
    let mut s = [0f64; 3];
    for px in p.data.as_chunks::<3>().0.iter() {
        for c in 0..3 {
            s[c] += px[c] as f64;
        }
    }
    let n = (p.data.len() / 3) as f64;
    [s[0] / n, s[1] / n, s[2] / n]
}

fn rgb_at(p: &Pixels, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * p.width + x) * 3) as usize;
    [p.data[i], p.data[i + 1], p.data[i + 2]]
}

// ---------------------------------------------------------------------------
// test_shot_blank

#[tokio::test]
async fn shot_blank_flags_white_not_painted_and_clips_are_viewport_space() {
    let Some(chrome) = chrome() else { return };
    let d = Daemon::start(&chrome, BTreeMap::new()).await;

    d.goto("white.html").await;
    let body = d.shot(&[]).await;
    assert_eq!(body["ok"], true);
    assert_eq!(body["blank_suspected"], true, "{body}");
    assert!(body["bytes"].as_u64().unwrap() > 0);
    let path = body["path"].as_str().unwrap();
    assert_eq!(std::fs::metadata(path).unwrap().len(), body["bytes"].as_u64().unwrap());
    assert!(path.ends_with("screenshot.png"), "fixed output path: {path}");
    let again = d.shot(&[]).await;
    assert_eq!(again["path"], body["path"], "the same file is overwritten");

    d.goto("painted.html").await;
    let body = d.shot(&[]).await;
    assert_eq!(body["ok"], true);
    assert_eq!(body["blank_suspected"], false, "{body}");

    // A clip on a scrolled page: viewport space, not document space.
    d.goto("widget.html").await;
    d.js("document.getElementById('color-change-target').scrollIntoView()")
        .await;
    let r = d
        .js("JSON.stringify(document.getElementById('color-change-target').getBoundingClientRect())")
        .await;
    let r: Value = serde_json::from_str(r.as_str().unwrap()).unwrap();
    let cx = r["x"].as_f64().unwrap() + r["width"].as_f64().unwrap() / 2.0;
    let cy = r["y"].as_f64().unwrap() + r["height"].as_f64().unwrap() / 2.0;
    let clip = format!("{},{},20,20", cx - 10.0, cy - 10.0);
    let body = d.shot(&[("clip", &clip)]).await;
    assert_eq!(body["clip"], clip, "{body}");
    assert!(body.get("visual").is_none(), "clips never feed the tracker");
    let avg = avg_rgb(&open(body["path"].as_str().unwrap()).rgb());
    assert!(
        avg[0] > 150.0 && avg[1] < 100.0 && avg[2] < 100.0,
        "clip sampled the wrong region: {avg:?}"
    );
    d.stop().await;
}

// ---------------------------------------------------------------------------
// test_shot_quality (+ argument errors)

#[tokio::test]
async fn shot_quality_gives_jpeg_for_direct_captures() {
    let Some(chrome) = chrome() else { return };
    let d = Daemon::start(&chrome, BTreeMap::new()).await;
    d.goto("normal.html").await;

    let s = d.shot(&[("fresh", "1"), ("quality", "90")]).await;
    let p = s["path"].as_str().unwrap();
    assert!(p.ends_with(".jpg") && s.get("frame").is_none(), "{s}");
    let o = open(p);
    assert_eq!((o.format, o.width, o.height), (img::Format::Jpeg, 1280, 800));

    let s = d.shot(&[("clip", "10,20,300,200"), ("quality", "80")]).await;
    let o = open(s["path"].as_str().unwrap());
    assert!(s["path"].as_str().unwrap().ends_with(".jpg"));
    assert_eq!((o.format, o.width, o.height), (img::Format::Jpeg, 300, 200));

    let s = d.shot(&[("clip", "10,20,300,200")]).await;
    assert!(s["path"].as_str().unwrap().ends_with(".png"));
    assert_eq!(open(s["path"].as_str().unwrap()).format, img::Format::Png);

    let (st, body) = d.get("/shot", &[("fresh", "1"), ("quality", "high")]).await;
    assert_eq!((st, body), (400, json!({"error": "quality must be an integer 1-100"})));
    let (st, body) = d.get("/shot", &[("clip", "1,2,3")]).await;
    assert_eq!((st, body), (400, json!({"error": "clip must be x,y,w,h"})));
    // clip_index with no index linked: Pyris's int() error surfaces as a 500.
    let (st, body) = d.get("/shot", &[("clip_index", "abc")]).await;
    assert_eq!(st, 500, "{body}");
    assert_eq!(
        body["error"],
        "ValueError: invalid literal for int() with base 10: 'abc'"
    );

    // scale: nearest-neighbour upscale, always PNG, reported as a float.
    let s = d.shot(&[("clip", "0,0,40,30"), ("scale", "2.5")]).await;
    assert_eq!(s["scale"], json!(2.5));
    let o = open(s["path"].as_str().unwrap());
    assert_eq!((o.format, o.width, o.height), (img::Format::Png, 100, 75));
    d.stop().await;
}

// ---------------------------------------------------------------------------
// test_visual_stagnation

#[tokio::test]
async fn shot_reports_visual_stagnation() {
    let Some(chrome) = chrome() else { return };
    let d = Daemon::start(&chrome, BTreeMap::new()).await;
    d.goto("white.html").await;
    let first = d.shot(&[]).await;
    assert!(first.get("visual").is_some(), "{first}");
    // Three actions ran (record_history bumps the counter; WP7 owns that).
    d.state.visual.lock().unwrap().acts += 3;
    let second = d.shot(&[]).await["visual"].clone();
    assert_eq!(second["changed_since_last_shot"], false, "{second}");
    assert_eq!(second["unchanged_shots"], 1);
    assert!(second["actions_since_visual_change"].as_u64().unwrap() >= 3);
    assert_eq!(d.state.visual.lock().unwrap().unchanged_shots, 1);
    // One line of text is a change.
    d.js("document.body.insertAdjacentHTML('afterbegin', '<p style=\"font:16px monospace\">MOM: Well, AA?</p>'); 'ok'")
        .await;
    let third = d.shot(&[]).await["visual"].clone();
    assert_eq!(
        third,
        json!({"changed_since_last_shot": true, "unchanged_shots": 0, "actions_since_visual_change": 0})
    );
    assert!(d.shot(&[("clip", "0,0,50,50")]).await.get("visual").is_none());
    d.stop().await;
}

// ---------------------------------------------------------------------------
// test_shot_frame_fed (and the screenshot action)

#[tokio::test]
async fn shot_rides_the_live_frame_store() {
    let Some(chrome) = chrome() else { return };
    let d = Daemon::start(&chrome, BTreeMap::new()).await;
    let frames = LiveFrames::start(&d.page).await;
    d.link(None, Some(frames.clone()));

    d.goto("animate.html").await;
    let first = d.shot(&[]).await;
    assert_eq!(first["frame"]["source"], "screencast", "{first}");
    assert!(first["path"].as_str().unwrap().ends_with("screenshot.jpg"));
    let o = open(first["path"].as_str().unwrap());
    assert_eq!((o.width, o.height), (1280, 800));
    let second = d.shot(&[]).await;
    assert!(
        second["frame"]["id"].as_u64() > first["frame"]["id"].as_u64(),
        "{first} {second}"
    );
    assert_eq!(second["visual"]["changed_since_last_shot"], true);
    assert!(second["frame"]["age_ms"].as_f64().unwrap() < 500.0);

    // A change made just before the shot is in the picture.
    d.goto("white.html").await;
    d.shot(&[]).await;
    d.js("document.body.style.background = '#ff0000'; 'ok'").await;
    let s = d.shot(&[]).await;
    let px = rgb_at(&open(s["path"].as_str().unwrap()).rgb(), 640, 400);
    assert!(px[0] > 200 && px[1] < 60 && px[2] < 60, "{px:?}");
    assert_eq!(s["visual"]["changed_since_last_shot"], true);

    // fresh=1: a lossless direct capture; clips capture directly too.
    d.goto("normal.html").await;
    let s = d.shot(&[("fresh", "1")]).await;
    assert!(
        s["path"].as_str().unwrap().ends_with(".png") && s.get("frame").is_none(),
        "{s}"
    );
    let o = open(s["path"].as_str().unwrap());
    assert_eq!((o.width, o.height), (1280, 800));
    d.goto("animate.html").await;
    let s = d.shot(&[("clip", "0,0,50,50")]).await;
    assert!(
        s["path"].as_str().unwrap().ends_with(".png") && s.get("frame").is_none(),
        "{s}"
    );
    let o = open(s["path"].as_str().unwrap());
    assert_eq!((o.width, o.height), (50, 50));

    // The screenshot action uses the frame store; a named .png is a real PNG.
    d.goto("animate.html").await;
    let fs_dir = d.state.paths.file_system_data_dir();
    let ctx = ActionCtx {
        instance: d.page.instance().clone(),
        page: d.page.clone(),
        state: d.state.clone(),
        index: Arc::new(FakeIndex::default()),
        frames: Some(frames.clone()),
        dispatch: None,
        available_file_paths: Vec::new(),
        file_system_dir: fs_dir.clone(),
    };
    let r = ScreenshotAction.run(&ctx, Map::new()).await.unwrap();
    let text = r.extracted_content.clone().unwrap();
    assert!(text.contains("live frame"), "{text}");
    let path = text
        .split("Screenshot saved to ")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap();
    assert!(
        Path::new(path).is_absolute() && path.ends_with(".jpg") && Path::new(path).exists(),
        "{path}"
    );
    assert!(path.starts_with(d.state.paths.data_dir.to_str().unwrap()));
    let o = open(path);
    assert_eq!((o.width, o.height), (1280, 800));
    assert_eq!(r.attachments, vec![path.to_string()]);
    let name = Path::new(path).file_name().unwrap().to_str().unwrap();
    assert_eq!(
        r.long_term_memory.unwrap(),
        format!("Screenshot saved to {name}. Full path: {path}")
    );
    // Every unnamed call gets its own file.
    let r2 = ScreenshotAction.run(&ctx, Map::new()).await.unwrap();
    assert_ne!(r2.attachments, r.attachments);
    let mut named = Map::new();
    named.insert("file_name".into(), json!("before.png"));
    ScreenshotAction.run(&ctx, named).await.unwrap();
    assert_eq!(
        open(fs_dir.join("before.png").to_str().unwrap()).format,
        img::Format::Png
    );
    // No frame store: a direct PNG capture, no live note.
    let ctx = ActionCtx { frames: None, ..ctx };
    let r = ScreenshotAction.run(&ctx, Map::new()).await.unwrap();
    let text = r.extracted_content.unwrap();
    assert!(!text.contains("live frame") && text.ends_with(".png"), "{text}");
    d.stop().await;
}

// ---------------------------------------------------------------------------
// test_shot_marks

/// An index over real DOM nodes: engine index = backend node id, page-space
/// boxes from the live layout (what WP1's snapshot reports).
async fn index_for(page: &Page, ids: &[&str]) -> (FakeIndex, BTreeMap<u64, [f64; 4]>) {
    let doc = page.send("DOM.getDocument", json!({"depth": 0})).await.unwrap();
    let root = doc["root"]["nodeId"].clone();
    let mut fake = FakeIndex::default();
    let mut viewport_boxes = BTreeMap::new();
    for id in ids {
        let q = page
            .send(
                "DOM.querySelector",
                json!({"nodeId": root, "selector": format!("#{id}")}),
            )
            .await
            .unwrap();
        let node = page
            .send("DOM.describeNode", json!({"nodeId": q["nodeId"]}))
            .await
            .unwrap();
        let backend = node["node"]["backendNodeId"].as_i64().unwrap();
        let r = page
            .evaluate(&format!(
                "(() => {{ const r = document.getElementById('{id}').getBoundingClientRect(); \
                   return [r.x + scrollX, r.y + scrollY, r.width, r.height, r.x, r.y]; }})()"
            ))
            .await
            .unwrap();
        let v: Vec<f64> = r.as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect();
        fake.engine.insert(
            backend as u64,
            EnhancedNode {
                backend_node_id: backend,
                tag: "button".into(),
                absolute_position: Some([v[0], v[1], v[2], v[3]]),
                ..Default::default()
            },
        );
        viewport_boxes.insert(backend as u64, [v[4], v[5], v[2], v[3]]);
    }
    (fake, viewport_boxes)
}

#[tokio::test]
async fn shot_marks_match_cdp_boxes_and_offset_into_clips() {
    let Some(chrome) = chrome() else { return };
    let d = Daemon::start(&chrome, BTreeMap::new()).await;
    d.goto("widget.html").await;
    // On-screen elements only: the calibration resolves the first index the
    // way click does, scrolling it into view (Pyris does the same), which
    // would move everything after the capture.
    let ids = ["plain-btn", "target-btn", "disabled-btn", "aria-disabled-btn"];
    let (fake, boxes) = index_for(&d.page, &ids).await;
    d.link(Some(Arc::new(fake)), None);

    let plain = d.shot(&[]).await;
    let plain_bytes = std::fs::read(plain["path"].as_str().unwrap()).unwrap();
    let marked = d.shot(&[("marks", "1")]).await;
    assert_eq!(marked["ok"], true);
    assert!(marked["marks_drawn"].as_u64().unwrap() >= 1, "{marked}");
    assert_eq!(
        marked["marks_drawn"].as_u64().unwrap() as usize,
        marked["marks"].as_array().unwrap().len()
    );
    assert_ne!(std::fs::read(marked["path"].as_str().unwrap()).unwrap(), plain_bytes);
    let keys: Vec<&str> = marked.as_object().unwrap().keys().map(String::as_str).collect();
    let pos = |k: &str| keys.iter().position(|x| *x == k).unwrap();
    assert!(pos("marks") + 1 == pos("marks_drawn"), "{keys:?}");
    for m in marked["marks"].as_array().unwrap() {
        let b = boxes[&m["index"].as_u64().unwrap()];
        for (k, v) in ["x", "y", "w", "h"].iter().zip(b) {
            assert!((m[*k].as_f64().unwrap() - v).abs() <= 1.0, "{m} vs {b:?}");
        }
    }
    // The overlay drew the first mark's colour on its bottom outline row.
    // Pyris scales by image width / layoutViewport.clientWidth, which
    // excludes a classic scrollbar (1280 / 1265 here): ported as is.
    let client_w = d.js("document.documentElement.clientWidth").await.as_f64().unwrap();
    let k = 1280.0 / client_w;
    let first = &marked["marks"][0];
    let im = open(marked["path"].as_str().unwrap()).rgb();
    let fx = first["x"].as_f64().unwrap() * k;
    let bottom = (first["y"].as_f64().unwrap() * k + first["h"].as_f64().unwrap() * k).trunc() as u32;
    let idx = first["index"].as_u64().unwrap() as usize;
    let colors = capture::marks::MARK_COLORS;
    let want = colors[idx % colors.len()];
    let rows: Vec<[u8; 3]> = (bottom - 1..=bottom + 1)
        .map(|y| rgb_at(&im, fx as u32 + 20, y))
        .collect();
    assert!(
        rows.contains(&want),
        "outline colour {want:?} at the bottom edge: {rows:?}"
    );

    // Inside a clip (scaled): reported in viewport px all the same.
    let m = &marked["marks"][0];
    let (mx, my) = (m["x"].as_f64().unwrap(), m["y"].as_f64().unwrap());
    let clip = format!(
        "{},{},{},{}",
        (mx - 10.0).max(0.0),
        (my - 10.0).max(0.0),
        m["w"].as_f64().unwrap() + 20.0,
        m["h"].as_f64().unwrap() + 20.0
    );
    let clipped = d.shot(&[("marks", "1"), ("clip", &clip), ("scale", "2")]).await;
    let same = clipped["marks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["index"] == m["index"])
        .unwrap_or_else(|| panic!("{clipped}"));
    assert!((same["x"].as_f64().unwrap() - mx).abs() <= 1.0 && (same["y"].as_f64().unwrap() - my).abs() <= 1.0);
    d.stop().await;
}

// ---------------------------------------------------------------------------
// /decode (new: Pyris has no tests for it)

fn code_png(content: &str, format: rxing::BarcodeFormat, w: i32, h: i32) -> String {
    use rxing::Writer;
    let m = rxing::MultiFormatWriter.encode(content, &format, w, h).unwrap();
    let (mw, mh) = (m.getWidth(), m.getHeight());
    let mut p = Pixels::filled(mw, mh, &[255]);
    for y in 0..mh {
        for x in 0..mw {
            if m.get(x, y) {
                p.data[(y * mw + x) as usize] = 0;
            }
        }
    }
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(img::encode_png(&p, PngLevel::Fast))
}

#[tokio::test]
async fn decode_reads_codes_in_the_viewport_and_in_clips() {
    let Some(chrome) = chrome() else { return };
    use rxing::BarcodeFormat as F;
    let qr = code_png("https://example.test/pyris?wp=4", F::QR_CODE, 200, 200);
    let dm = code_png("WP4-DATAMATRIX", F::DATA_MATRIX, 120, 120);
    let ean = code_png("4006381333931", F::EAN_13, 300, 90);
    let c128 = code_png("PYRIS-128", F::CODE_128, 300, 90);
    let page = format!(
        "<!doctype html><title>codes</title><style>body{{margin:0;background:#fff}} img{{position:absolute;image-rendering:pixelated}}</style>\
         <img id=qr style='left:40px;top:40px' src='data:image/png;base64,{qr}'>\
         <img id=dm style='left:400px;top:40px;width:240px;height:240px' src='data:image/png;base64,{dm}'>\
         <img id=ean style='left:40px;top:400px' src='data:image/png;base64,{ean}'>\
         <img id=c128 style='left:500px;top:400px' src='data:image/png;base64,{c128}'>"
    );
    let mut extra = BTreeMap::new();
    extra.insert("codes.html".to_string(), page);
    let d = Daemon::start(&chrome, extra).await;
    d.goto("codes.html").await;

    let (st, body) = d.get("/decode", &[]).await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["ok"], true);
    assert_eq!(body["found"], true);
    assert_eq!(body["blank_suspected"], false);
    let results = body["results"].as_array().unwrap();
    let find = |fmt: &str| results.iter().find(|r| r["format"] == fmt).cloned();
    let q = find("QRCODE").unwrap_or_else(|| panic!("{body}"));
    assert_eq!(q["payload"], "https://example.test/pyris?wp=4");
    // The QR's box covers the symbol (40..240 incl. its quiet zone).
    let bx = &q["box"];
    let (x, y, w, h) = (
        bx["x"].as_i64().unwrap(),
        bx["y"].as_i64().unwrap(),
        bx["w"].as_i64().unwrap(),
        bx["h"].as_i64().unwrap(),
    );
    assert!(
        (40..=90).contains(&x) && (40..=90).contains(&y) && (100..=200).contains(&w) && (100..=200).contains(&h),
        "{q}"
    );
    assert_eq!(
        find("DATAMATRIX").map(|r| r["payload"].clone()),
        Some(json!("WP4-DATAMATRIX")),
        "{body}"
    );
    assert_eq!(
        find("EAN13").map(|r| r["payload"].clone()),
        Some(json!("4006381333931")),
        "{body}"
    );
    assert_eq!(
        find("CODE128").map(|r| r["payload"].clone()),
        Some(json!("PYRIS-128")),
        "{body}"
    );

    // A clip decodes just that region; boxes are in captured-image pixels.
    let (st, body) = d.get("/decode", &[("clip", "30,30,220,220")]).await;
    assert_eq!(st, 200);
    assert_eq!(body["clip"], "30,30,220,220");
    assert_eq!(body["results"].as_array().unwrap().len(), 1, "{body}");
    assert_eq!(body["results"][0]["format"], "QRCODE");
    assert!(body["results"][0]["box"]["x"].as_i64().unwrap() < 60);

    // Nothing there: found false, not an error.
    let (st, body) = d.get("/decode", &[("clip", "900,600,100,100")]).await;
    assert_eq!(st, 200);
    assert_eq!(
        (body["found"].clone(), body["results"].clone()),
        (json!(false), json!([]))
    );
    assert_eq!(
        body["blank_suspected"], true,
        "a uniform clip is flagged (no alternates for clips)"
    );
    d.stop().await;
}

#[tokio::test]
async fn decode_and_shot_need_a_session() {
    let data = tempfile::tempdir().unwrap();
    let state = DaemonState::for_config(config(None, data.path()));
    let mut router = Router::with_stubs();
    capture::register(&mut router);
    for path in ["/shot", "/decode"] {
        let resp = router.dispatch(state.clone(), Request::get(path)).await;
        assert_eq!(resp.status, 400);
        assert_eq!(resp.json_value().unwrap(), &json!({"error": "no session"}));
    }
}

// ---------------------------------------------------------------------------
// /diff (new) and /align (test_align): pure image math, no browser.

struct Offline {
    state: Arc<DaemonState>,
    router: Router,
    data: tempfile::TempDir,
}

impl Offline {
    fn new() -> Offline {
        let data = tempfile::tempdir().unwrap();
        let state = DaemonState::for_config(config(None, data.path()));
        let mut router = Router::with_stubs();
        capture::register(&mut router);
        Offline { state, router, data }
    }

    fn save(&self, name: &str, p: &Pixels) -> String {
        let path = self.data.path().join(name);
        std::fs::write(&path, img::encode_png(p, PngLevel::Fast)).unwrap();
        path.to_string_lossy().into_owned()
    }

    async fn get(&self, path: &str, q: &[(&str, &str)]) -> (u16, Value) {
        let mut req = Request::get(path);
        for (k, v) in q {
            req = req.with_query(k, v);
        }
        let resp = self.router.dispatch(self.state.clone(), req).await;
        (resp.status, resp.json_value().cloned().unwrap_or(Value::Null))
    }
}

fn fill(p: &mut Pixels, x0: u32, y0: u32, x1: u32, y1: u32, px: &[u8]) {
    let c = p.channels;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * p.width + x) as usize * c;
            p.data[i..i + c].copy_from_slice(px);
        }
    }
}

fn pattern(w: u32, h: u32) -> Pixels {
    let mut p = Pixels::new(w, h, 3);
    for y in 0..h {
        for x in 0..w {
            for c in 0..3 {
                p.data[((y * w + x) * 3 + c) as usize] = ((x * 37 + y * 91 + c * 53 + x * y * 7) % 256) as u8;
            }
        }
    }
    p
}

#[tokio::test]
async fn diff_finds_changed_regions_and_writes_a_heatmap() {
    let o = Offline::new();
    let a = Pixels::filled(200, 100, &[255, 255, 255]);
    let mut b = a.clone();
    fill(&mut b, 30, 40, 50, 50, &[0, 0, 0]); // 20x10 = 200 px
    fill(&mut b, 150, 10, 152, 12, &[0, 0, 0]); // 2x2 speck, under min_area
    fill(&mut b, 100, 80, 104, 84, &[240, 240, 240]); // 4x4, under threshold
    let (pa, pb) = (o.save("a.png", &a), o.save("b.png", &b));
    let (st, body) = o.get("/diff", &[("shot_a", &pa), ("shot_b", &pb)]).await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["changed_pixels"], 204);
    assert_eq!(body["total_pixels"], 20000);
    assert_eq!(
        body["regions"],
        json!([{"x": 30, "y": 40, "w": 20, "h": 10, "area": 200}])
    );
    assert_eq!(
        (body["threshold"].clone(), body["min_area"].clone()),
        (json!(24), json!(16))
    );
    assert!(body.get("note").is_none());
    let keys: Vec<&String> = body.as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        [
            "ok",
            "changed_pixels",
            "total_pixels",
            "regions",
            "heatmap_path",
            "threshold",
            "min_area"
        ]
    );
    let heat = body["heatmap_path"].as_str().unwrap();
    assert!(Path::new(heat)
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("diff_"));
    let h = open(heat).rgb();
    assert_eq!((h.width, h.height), (200, 100));
    // Red 3px outline, drawn inward from [30,40,50,50] (Pillow's rectangle).
    assert_eq!(rgb_at(&h, 30, 40), [255, 0, 0]);
    assert_eq!(rgb_at(&h, 32, 45), [255, 0, 0]);
    assert_eq!(rgb_at(&h, 50, 50), [255, 0, 0]);
    assert_eq!(rgb_at(&h, 40, 45), [255, 255, 255], "image A inside the box");
    assert_eq!(rgb_at(&h, 29, 39), [255, 255, 255]);

    // Parameters: clamped, and Python's int() rules.
    let (_, body) = o
        .get(
            "/diff",
            &[("shot_a", &pa), ("shot_b", &pb), ("threshold", "10"), ("min_area", "1")],
        )
        .await;
    assert_eq!(body["changed_pixels"], 220);
    assert_eq!(body["regions"].as_array().unwrap().len(), 3);
    assert_eq!(body["regions"][0]["area"], 200);
    let (_, body) = o
        .get(
            "/diff",
            &[("shot_a", &pa), ("shot_b", &pb), ("threshold", "x"), ("min_area", "0")],
        )
        .await;
    assert_eq!(
        (body["threshold"].clone(), body["min_area"].clone()),
        (json!(24), json!(1))
    );
    let (_, body) = o
        .get("/diff", &[("shot_a", &pa), ("shot_b", &pb), ("threshold", "999")])
        .await;
    assert_eq!(body["threshold"], 255);

    // A differently sized shot_b is resized (Pillow BICUBIC) to match.
    let (pa2, pb2) = (
        o.save("pat_a.png", &pattern(120, 80)),
        o.save("pat_b.png", &pattern(60, 40)),
    );
    for (t, want) in [("24", 9295), ("100", 6028), ("200", 593)] {
        let (_, body) = o
            .get("/diff", &[("shot_a", &pa2), ("shot_b", &pb2), ("threshold", t)])
            .await;
        assert_eq!(body["changed_pixels"], want, "threshold {t}: Pillow+numpy give {want}");
        assert_eq!(
            body["note"],
            "shot_b resized from its own size to match shot_a (120x80)"
        );
    }

    // Unrelated images: labelling skipped past 500000 changed pixels.
    let big_a = Pixels::filled(1000, 600, &[0, 0, 0]);
    let big_b = Pixels::filled(1000, 600, &[255, 255, 255]);
    let (ba, bb) = (o.save("big_a.png", &big_a), o.save("big_b.png", &big_b));
    let (_, body) = o.get("/diff", &[("shot_a", &ba), ("shot_b", &bb)]).await;
    assert_eq!(body["changed_pixels"], 600000);
    assert_eq!(body["regions"], json!([]));
    assert_eq!(
        body["note"],
        "changed_pixels (600000) exceeds 500000; region labeling skipped (the two images are likely unrelated or one is blank) -- regions is empty, check changed_pixels/total_pixels instead."
    );

    // Transparent PNGs are flattened over white before comparing.
    let clear = Pixels::filled(200, 100, &[0, 0, 0, 0]);
    let pc = o.save("clear.png", &clear);
    let (_, body) = o.get("/diff", &[("shot_a", &pa), ("shot_b", &pc)]).await;
    assert_eq!(body["changed_pixels"], 0);
}

#[tokio::test]
async fn diff_and_align_enforce_the_trust_boundary() {
    let o = Offline::new();
    let a = o.save("a.png", &Pixels::filled(10, 10, &[0, 0, 0]));
    let outside = tempfile::tempdir().unwrap();
    let out_png = outside.path().join("x.png");
    std::fs::write(
        &out_png,
        img::encode_png(&Pixels::filled(10, 10, &[0, 0, 0]), PngLevel::Fast),
    )
    .unwrap();
    let out_png = out_png.to_string_lossy().into_owned();
    let dotdot = format!("{}/../{}", o.data.path().display(), "nope.png");

    type Case<'a> = (&'a str, Vec<(&'a str, &'a str)>, &'a str);
    let cases: Vec<Case> = vec![
        (
            "/diff",
            vec![("shot_a", &a)],
            "shot_a and shot_b (file paths) are required",
        ),
        (
            "/diff",
            vec![("shot_a", &a), ("shot_b", "")],
            "shot_a and shot_b (file paths) are required",
        ),
        (
            "/diff",
            vec![("shot_a", "/etc/passwd"), ("shot_b", "/etc/hosts")],
            "shot_a/shot_b must resolve under this daemon's data or project dir",
        ),
        (
            "/diff",
            vec![("shot_a", &a), ("shot_b", &out_png)],
            "shot_a/shot_b must resolve under this daemon's data or project dir",
        ),
        (
            "/diff",
            vec![("shot_a", &a), ("shot_b", &dotdot)],
            "shot_a/shot_b must resolve under this daemon's data or project dir",
        ),
        (
            "/align",
            vec![("img_a", "/tmp/whatever.png")],
            "img_a and img_b (file paths) are required",
        ),
        (
            "/align",
            vec![("img_a", "/etc/passwd"), ("img_b", "/etc/hosts")],
            "img_a/img_b must resolve under this daemon's data or project dir",
        ),
    ];
    for (path, q, want) in cases {
        let (st, body) = o.get(path, &q).await;
        assert_eq!((st, body), (400, json!({"error": want})), "{path} {q:?}");
    }
    let missing = o.data.path().join("missing.png").to_string_lossy().into_owned();
    let (st, body) = o.get("/diff", &[("shot_a", &a), ("shot_b", &missing)]).await;
    assert_eq!(
        (st, body),
        (400, json!({"error": "shot_a or shot_b does not exist on disk"}))
    );
    let (st, body) = o.get("/align", &[("img_a", &a), ("img_b", &missing)]).await;
    assert_eq!(
        (st, body),
        (400, json!({"error": "img_a or img_b does not exist on disk"}))
    );
    // A symlink inside the data dir pointing out is refused.
    #[cfg(unix)]
    {
        let link = o.data.path().join("link.png");
        std::os::unix::fs::symlink(&out_png, &link).unwrap();
        let (st, _) = o
            .get("/diff", &[("shot_a", &a), ("shot_b", link.to_str().unwrap())])
            .await;
        assert_eq!(st, 400);
    }
    // A non-image under the data dir: Pillow's error, as a 500.
    let junk = o.data.path().join("junk.png");
    std::fs::write(&junk, b"not an image").unwrap();
    let (st, body) = o
        .get("/diff", &[("shot_a", &a), ("shot_b", junk.to_str().unwrap())])
        .await;
    assert_eq!(st, 500, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .starts_with("UnidentifiedImageError: cannot identify image file"),
        "{body}"
    );
}

#[tokio::test]
async fn align_finds_known_offsets() {
    let o = Offline::new();
    // Synthetic: exact ground truth.
    let mut bg = Pixels::filled(300, 100, &[40, 40, 40]);
    fill(&mut bg, 177, 20, 217, 60, &[200, 30, 30]);
    let piece = Pixels::filled(40, 40, &[200, 30, 30]);
    let (pa, pb) = (o.save("align_bg.png", &bg), o.save("align_piece.png", &piece));
    let (st, body) = o.get("/align", &[("img_a", &pa), ("img_b", &pb), ("y0", "20")]).await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["ok"], true);
    assert_eq!(body["x"], 177);
    assert_eq!(body["score"], json!(0.0));
    assert!(body["runners_up"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["score"].as_f64().unwrap() > 0.0));
    assert_eq!(body["runners_up"].as_array().unwrap().len(), 5);
    assert_eq!(body["search_range"], json!({"x_min": 0, "x_max": 260}));

    // RGBA template: the transparent surround is excluded from the score.
    let mut bg2 = Pixels::filled(200, 60, &[10, 10, 10]);
    fill(&mut bg2, 120, 10, 150, 40, &[0, 200, 0]);
    let mut piece2 = Pixels::filled(30, 30, &[0, 0, 0, 0]);
    fill(&mut piece2, 5, 10, 25, 20, &[0, 200, 0, 255]);
    let (pa, pb) = (o.save("align_bg2.png", &bg2), o.save("align_piece2.png", &piece2));
    let (st, body) = o.get("/align", &[("img_a", &pa), ("img_b", &pb), ("y0", "10")]).await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["x"], 115);
    assert_eq!(body["score"], json!(0.0));

    // Oversized template, empty range.
    let (pa, pb) = (
        o.save("align_small_bg.png", &Pixels::filled(50, 50, &[0, 0, 0])),
        o.save("align_big_piece.png", &Pixels::filled(100, 100, &[0, 0, 0])),
    );
    let (st, body) = o.get("/align", &[("img_a", &pa), ("img_b", &pb)]).await;
    assert_eq!(
        (st, body),
        (
            400,
            json!({"error": "img_b (100x100) at y0=0 does not fit inside img_a (50x50)"})
        )
    );
    let (pa, pb) = (o.save("align_bg.png", &bg), o.save("align_piece.png", &piece));
    let (st, body) = o
        .get(
            "/align",
            &[("img_a", &pa), ("img_b", &pb), ("x_min", "200"), ("x_max", "100")],
        )
        .await;
    assert_eq!(
        (st, body),
        (400, json!({"error": "empty search range (x_max < x_min)"}))
    );

    // The real GeeTest trial images: the whole response equals Pyris's
    // (numpy) to the last rounded digit.
    let bg_path = o.data.path().join("geetest_bg.png");
    let piece_path = o.data.path().join("geetest_piece.png");
    std::fs::copy(fixtures_dir().join("geetest_bg.png"), &bg_path).unwrap();
    std::fs::copy(fixtures_dir().join("geetest_piece.png"), &piece_path).unwrap();
    let (bg_s, piece_s) = (bg_path.to_str().unwrap(), piece_path.to_str().unwrap());
    let (st, body) = o
        .get("/align", &[("img_a", bg_s), ("img_b", piece_s), ("y0", "10")])
        .await;
    assert_eq!(st, 200, "{body}");
    assert!((body["x"].as_i64().unwrap() - 184).abs() <= 2 && body["score"].as_f64().unwrap() < 60.0);
    assert_eq!(
        body,
        json!({"ok": true, "x": 183, "score": 56.71, "y0": 10, "search_range": {"x_min": 0, "x_max": 220},
               "runners_up": [{"x": 184, "score": 56.74}, {"x": 185, "score": 56.92}, {"x": 182, "score": 57.02},
                              {"x": 186, "score": 57.18}, {"x": 181, "score": 57.49}]})
    );
    let (_, body) = o
        .get("/align", &[("img_a", bg_s), ("img_b", piece_s), ("y0", "nope")])
        .await;
    assert_eq!(
        (body["y0"].clone(), body["x"].clone(), body["score"].clone()),
        (json!(0), json!(183), json!(65.29))
    );
}
