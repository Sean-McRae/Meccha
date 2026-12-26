//! The net package (network, frames, observability) against real headless Chromium and
//! local fixture servers (plain HTTP, a second origin, and a self-signed
//! HTTPS twin). Mirrors the contract's test_console, test_fetch, test_apis_status0,
//! test_downloads, test_upload (allowlist side) and test_browser_dead, plus
//! /frames, /js, /focus, /tabs and the security and about:blank watchdogs.
//! Every test skips (passes with a printed reason) when no Chrome is found.
//! Nothing here talks to anything but 127.0.0.1.

use crate::chrome;
use meccha_browser::net::{self, Provenance};
use meccha_browser::session::BrowserInstance;
use meccha_browser::{DaemonState, LaunchConfig, Request, Response, Router};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;

fn config(chrome: &Path, data: &Path) -> LaunchConfig {
    LaunchConfig {
        chrome_path: Some(chrome.to_path_buf()),
        headless: Some(true),
        data_dir: data.to_path_buf(),
        extensions: false,
        ..LaunchConfig::default()
    }
}

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/browser")
}

fn content_type(path: &str) -> &'static str {
    if path.ends_with(".html") {
        "text/html"
    } else if path.ends_with(".json") {
        "application/json"
    } else {
        "application/octet-stream"
    }
}

/// The contract's `_FixtureHandler`: static fixtures plus /setcookie,
/// /echo-cookies, /hang and /reset (closes the connection unanswered).
async fn handle<S: AsyncRead + AsyncWrite + Unpin>(mut sock: S) {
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
    let target = head.split_whitespace().nth(1).unwrap_or("/").to_string();
    let path = target.split('?').next().unwrap_or("/").to_string();
    let cookie = head
        .lines()
        .find_map(|l| {
            l.strip_prefix("Cookie: ")
                .or_else(|| l.strip_prefix("cookie: "))
        })
        .unwrap_or("")
        .trim()
        .to_string();
    let ua = head
        .lines()
        .find_map(|l| l.strip_prefix("User-Agent: "))
        .unwrap_or("")
        .trim()
        .to_string();
    let mut extra = String::new();
    let (status, ctype, body): (&str, &str, Vec<u8>) = if path.starts_with("/setcookie") {
        extra.push_str("Set-Cookie: meccha_test=cookievalue; HttpOnly; Path=/\r\n");
        ("200 OK", "text/html", b"cookie set".to_vec())
    } else if path.starts_with("/echo-cookies") {
        let body = json!({"cookie": cookie, "ua": ua}).to_string().into_bytes();
        extra.push_str("Cache-Control: no-store\r\nETag: \"e1\"\r\n");
        ("200 OK", "application/json", body)
    } else if path == "/hang" {
        tokio::time::sleep(Duration::from_secs(60)).await;
        return;
    } else if path == "/reset" {
        let _ = sock.shutdown().await;
        return;
    } else if path == "/redirect" {
        let resp = "HTTP/1.1 302 Found\r\nLocation: /normal_data.json\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let _ = sock.write_all(resp.as_bytes()).await;
        let _ = sock.shutdown().await;
        return;
    } else {
        let file = fixtures().join(path.trim_start_matches('/'));
        match std::fs::read(&file) {
            Ok(b) if file.is_file() => ("200 OK", content_type(&path), b),
            _ => ("404 Not Found", "text/plain", b"nope".to_vec()),
        }
    };
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
        body.len()
    );
    let _ = sock.write_all(resp.as_bytes()).await;
    let _ = sock.write_all(&body).await;
    let _ = sock.shutdown().await;
}

async fn fixture_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((sock, _)) = listener.accept().await {
            tokio::spawn(handle(sock));
        }
    });
    format!("http://127.0.0.1:{port}")
}

/// `https_fixture_server`: the same handler over TLS with a
/// throwaway self-signed certificate for 127.0.0.1 (Chrome runs with
/// `--ignore-certificate-errors`).
async fn https_fixture_server() -> String {
    use tokio_rustls::rustls;
    let ck = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
    let cert = rustls::pki_types::CertificateDer::from(ck.cert.der().to_vec());
    let key = rustls::pki_types::PrivateKeyDer::try_from(ck.key_pair.serialize_der()).unwrap();
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(cfg));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((sock, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                if let Ok(tls) = acceptor.accept(sock).await {
                    handle(tls).await;
                }
            });
        }
    });
    format!("https://127.0.0.1:{port}")
}

/// A started session the way the control package's /start leaves it: `S['session']`,
/// `S['har']`, then the net package's `on_session_start`.
struct Session {
    st: Arc<DaemonState>,
    inst: Arc<BrowserInstance>,
    router: Router,
    _data: tempfile::TempDir,
}

impl Session {
    async fn start(chrome: &Path, har: Option<String>) -> Session {
        Self::start_with(chrome, har, &[]).await
    }

    async fn start_with(chrome: &Path, har: Option<String>, extra_args: &[&str]) -> Session {
        let data = tempfile::tempdir().unwrap();
        let mut cfg = config(chrome, data.path());
        cfg.extra_args
            .extend(extra_args.iter().map(|a| a.to_string()));
        let st = DaemonState::for_config(cfg);
        let inst = Self::launch(&st, har).await;
        let mut router = Router::with_stubs();
        net::register(&mut router);
        Session {
            st,
            inst,
            router,
            _data: data,
        }
    }

    async fn launch(st: &Arc<DaemonState>, har: Option<String>) -> Arc<BrowserInstance> {
        let inst = st.browser.start().await.unwrap();
        {
            let mut s = st.session.lock().unwrap();
            s.instance = Some(inst.clone());
            s.har = har.clone();
            s.browser_dead = false;
        }
        net::on_session_start(st, &inst, har.as_deref()).await;
        inst
    }

    /// The control package's /stop then /start on the same daemon.
    async fn restart(&mut self, har: Option<String>) {
        net::on_session_stop(&self.st).await;
        self.st.session.lock().unwrap().instance = None;
        let _ = self.st.browser.shutdown().await;
        self.inst = Self::launch(&self.st, har).await;
    }

    async fn call(&self, req: Request) -> Response {
        self.router.dispatch(self.st.clone(), req).await
    }

    async fn get(&self, path: &str, query: &[(&str, &str)]) -> (u16, Value) {
        let mut req = Request::get(path);
        for (k, v) in query {
            req = req.with_query(k, v);
        }
        let r = self.call(req).await;
        (r.status, r.json_value().cloned().unwrap_or(Value::Null))
    }

    async fn js(&self, code: &str) -> (u16, Value) {
        let r = self.call(Request::post("/js", json!({"code": code}))).await;
        (r.status, r.json_value().cloned().unwrap_or(Value::Null))
    }

    /// The actions package's navigate: load, then browser-use's awaited NavigationCompleteEvent.
    async fn goto(&self, url: &str) {
        let page = self.inst.focused_page().await.unwrap();
        page.navigate(url).await.unwrap();
        net::on_navigation_complete(&self.st, page.target_id(), url).await;
    }

    async fn focused_url(&self) -> String {
        self.inst.focused_page().await.unwrap().url().await.unwrap()
    }

    /// The control package's /stop: the net package first (HAR written), then the browser.
    async fn stop(self) {
        net::on_session_stop(&self.st).await;
        self.st.session.lock().unwrap().instance = None;
        let _ = self.st.browser.shutdown().await;
    }
}

async fn poll<T>(secs: u64, mut f: impl AsyncFnMut() -> Option<T>) -> Option<T> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(v) = f().await {
            return Some(v);
        }
        if tokio::time::Instant::now() > deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn has_arg(e: &Value, s: &str) -> bool {
    e["args"]
        .as_array()
        .is_some_and(|a| a.iter().any(|x| x == s))
}

// ---------------------------------------------------------------------------
// test_console

#[tokio::test]
async fn console_log_captures_console_calls_and_uncaught_exceptions() {
    let Some(chrome) = chrome() else { return };
    let base = fixture_server().await;
    let s = Session::start(&chrome, None).await;
    s.goto(&format!("{base}/widget.html")).await;
    let (code, r) = s
        .js("console.log('meccha-console-test', 42); console.error('meccha-error-test')")
        .await;
    assert_eq!(code, 200, "{r}");
    let found = poll(5, async || {
        let (_, v) = s.get("/console", &[]).await;
        let entries = v["console"].as_array()?.clone();
        let log = entries
            .iter()
            .find(|e| e["type"] == "log" && has_arg(e, "meccha-console-test"))?
            .clone();
        let err = entries
            .iter()
            .find(|e| e["type"] == "error" && has_arg(e, "meccha-error-test"))?
            .clone();
        Some((log, err))
    })
    .await;
    let (log, err) = found.expect("console.log and console.error were captured");
    assert!(has_arg(&log, "42"), "{log}");
    assert_eq!(log["kind"], "console");
    assert!(log["timestamp"].is_number());
    assert_eq!(err["args"], json!(["meccha-error-test"]));

    s.js("setTimeout(() => { throw new Error('meccha-uncaught-test') }, 0)")
        .await;
    let exc = poll(5, async || {
        let (_, v) = s.get("/console", &[]).await;
        v["console"]
            .as_array()?
            .iter()
            .find(|e| {
                e["kind"] == "exception"
                    && e["description"]
                        .as_str()
                        .unwrap_or("")
                        .contains("meccha-uncaught-test")
            })
            .cloned()
    })
    .await
    .expect("uncaught exception was captured");
    let keys: Vec<&str> = exc
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        ["kind", "text", "description", "url", "line", "timestamp"]
    );
    // Read-only: a second poll still sees everything.
    let (_, again) = s.get("/console", &[]).await;
    assert!(again["console"].as_array().unwrap().len() >= 3);
    s.stop().await;
}

// ---------------------------------------------------------------------------
// test_fetch

#[tokio::test]
async fn fetch_reads_with_session_cookies_and_leaves_the_tab() {
    let Some(chrome) = chrome() else { return };
    let base = fixture_server().await;
    let xorigin = fixture_server().await;
    let s = Session::start(&chrome, None).await;
    let seen: Arc<Mutex<Vec<Provenance>>> = Arc::default();
    let seen2 = seen.clone();
    net::set_provenance_hook(
        &s.st,
        Some(Arc::new(move |p: &Provenance| {
            seen2.lock().unwrap().push(p.clone())
        })),
    );

    // test_fetch_returns_body_and_leaves_tab
    s.goto(&format!("{base}/normal.html")).await;
    let before = s.focused_url().await;
    let (code, r) = s
        .get("/fetch", &[("url", &format!("{base}/normal_data.json"))])
        .await;
    assert_eq!(code, 200);
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["status"], 200);
    assert!(r["body"].as_str().unwrap().contains("hello"), "{r}");
    assert_eq!(r["truncated"], false);
    assert_eq!(r["content_type"], "application/json");
    assert_eq!(r["url"], format!("{base}/normal_data.json"));
    let keys: Vec<&str> = r.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "ok",
            "status",
            "url",
            "content_type",
            "cache_headers",
            "body",
            "truncated"
        ]
    );
    assert_eq!(s.focused_url().await, before, "the live tab never moved");
    assert!(seen
        .lock()
        .unwrap()
        .iter()
        .any(|p| p.endpoint == "GET /fetch" && p.sources[0] == format!("{base}/normal_data.json")));

    // test_fetch_sends_httponly_cookie (and the browser's user agent,
    // aiohttp's header order, the original-case cache headers)
    s.goto(&format!("{base}/setcookie")).await;
    let (_, r) = s
        .get("/fetch", &[("url", &format!("{base}/echo-cookies"))])
        .await;
    assert_eq!(r["ok"], true, "{r}");
    let echoed: Value = serde_json::from_str(r["body"].as_str().unwrap()).unwrap();
    assert!(
        echoed["cookie"]
            .as_str()
            .unwrap()
            .contains("meccha_test=cookievalue"),
        "{r}"
    );
    let ua = s.js("navigator.userAgent").await.1["result"].clone();
    assert_eq!(echoed["ua"], ua);
    assert_eq!(
        r["cache_headers"],
        json!({"Cache-Control": "no-store", "ETag": "\"e1\""})
    );

    // test_fetch_cross_origin
    s.goto(&format!("{base}/normal.html")).await;
    let (_, r) = s
        .get("/fetch", &[("url", &format!("{xorigin}/normal_data.json"))])
        .await;
    assert_eq!(r["ok"], true, "{r}");
    assert!(r["body"].as_str().unwrap().contains("hello"));

    // Redirects are followed; `url` is the final one.
    let (_, r) = s
        .get("/fetch", &[("url", &format!("{base}/redirect"))])
        .await;
    assert_eq!(r["url"], format!("{base}/normal_data.json"), "{r}");

    // test_fetch_transport_error_is_json
    let (code, r) = s.get("/fetch", &[("url", "http://127.0.0.1:1/nope")]).await;
    assert_eq!(code, 200);
    assert_eq!(r["ok"], false);
    assert_eq!(
        r["error"],
        "ClientConnectorError: Cannot connect to host 127.0.0.1:1 ssl:default [Connect call failed ('127.0.0.1', 1)]"
    );

    // test_fetch_rejects_non_http_url
    let (code, r) = s.get("/fetch", &[("url", "javascript:alert(1)")]).await;
    assert_eq!(code, 400);
    assert_eq!(
        r,
        json!({"ok": false, "error": "url must be absolute http(s)"})
    );

    // Certificates are verified, as aiohttp does.
    let tls = https_fixture_server().await;
    let (_, r) = s
        .get("/fetch", &[("url", &format!("{tls}/normal_data.json"))])
        .await;
    assert_eq!(r["ok"], false);
    assert!(
        r["error"]
            .as_str()
            .unwrap()
            .starts_with("ClientConnectorCertificateError: Cannot connect to host 127.0.0.1:"),
        "{r}"
    );

    // The bounded read: a server that never answers gives the 504 first.
    let (code, r) = s
        .get(
            "/fetch",
            &[("url", &format!("{base}/hang")), ("timeout", "1")],
        )
        .await;
    assert_eq!(code, 504);
    assert_eq!(r["error"], "timeout");
    assert!(r["message"]
        .as_str()
        .unwrap()
        .starts_with("GET /fetch exceeded 1s"));
    s.stop().await;
}

// ---------------------------------------------------------------------------
// test_apis_status0

#[tokio::test]
async fn status0_reset_surfaces_in_apis_failed() {
    let Some(chrome) = chrome() else { return };
    let tls = https_fixture_server().await;
    let hardir = tempfile::tempdir().unwrap();
    let har = hardir
        .path()
        .join("session.har")
        .to_string_lossy()
        .into_owned();
    let s = Session::start(&chrome, Some(har.clone())).await;
    s.goto(&format!("{tls}/reset.html")).await;
    let r = poll(20, async || {
        let (code, v) = s.get("/apis", &[]).await;
        assert_eq!(code, 200, "{v}");
        v["failed"]
            .as_array()
            .is_some_and(|f| !f.is_empty())
            .then_some(v)
    })
    .await
    .expect("a failed API call appeared");
    assert_eq!(r["fresh"], true, "{r}");
    let failed: Vec<&Value> = r["failed"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["url"].as_str().unwrap().contains("/reset"))
        .collect();
    assert!(!failed.is_empty(), "{r}");
    assert_eq!(failed[0]["status"], 0, "{r}");
    let calls: Vec<&Value> = r["api_calls"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["url"].as_str().unwrap().contains("/reset"))
        .collect();
    assert_eq!(calls[0]["status"], 0, "{r}");
    assert!(r["total_requests"].as_u64().unwrap() >= 2);

    // The flushed HAR is browser-use's shape (omit mode, no resourceType).
    // content.size comes from a spawned getResponseBody, which Chrome
    // answers a few ms after the load, so poll the flushes for it.
    let page_entry = poll(10, async || {
        s.get("/apis", &[]).await;
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&har).ok()?).ok()?;
        assert_eq!(
            doc["log"]["creator"],
            json!({"name": "browser-use", "version": "0.13.11"})
        );
        let e = doc["log"]["entries"]
            .as_array()?
            .iter()
            .find(|e| {
                e["request"]["url"]
                    .as_str()
                    .is_some_and(|u| u.ends_with("/reset.html"))
            })?
            .clone();
        (e["response"]["content"]["size"].as_u64()? > 0).then_some(e)
    })
    .await
    .expect("the page itself is recorded with its body size");
    assert!(page_entry["request"].get("resourceType").is_none());
    assert_eq!(page_entry["response"]["status"], 200);
    assert!(page_entry["response"]["content"].get("text").is_none());
    // omit mode: no text; compression only for a non-empty body.
    assert_eq!(
        page_entry["response"]["content"],
        json!({"mimeType": "text/html", "size": 746, "compression": 0})
    );
    assert!(page_entry["pageref"].as_str().unwrap().starts_with("page@"));
    assert_eq!(page_entry["_securityDetails"]["protocol"], "TLS 1.3");

    // /stop writes the HAR; S['har'] outlives the session, so /apis still
    // reads the last file (not fresh).
    let st = s.st.clone();
    let mut router = Router::with_stubs();
    net::register(&mut router);
    s.stop().await;
    let r = router.dispatch(st.clone(), Request::get("/apis")).await;
    let v = r.json_value().unwrap();
    assert_eq!(v["fresh"], false);
    assert!(!v["failed"].as_array().unwrap().is_empty());
    assert!(!Path::new(&format!("{har}.tmp")).exists());
}

// ---------------------------------------------------------------------------
// test_downloads, test_upload (allowlist side)

/// A trusted click at the centre of `selector`.
async fn click(s: &Session, selector: &str) {
    let (_, r) = s
        .js(&format!(
            "(() => {{ const r = document.querySelector({}).getBoundingClientRect(); \
             return [r.left + r.width / 2, r.top + r.height / 2]; }})()",
            serde_json::to_string(selector).unwrap()
        ))
        .await;
    let (x, y) = (
        r["result"][0].as_f64().unwrap(),
        r["result"][1].as_f64().unwrap(),
    );
    let page = s.inst.focused_page().await.unwrap();
    for t in ["mousePressed", "mouseReleased"] {
        page.send(
            "Input.dispatchMouseEvent",
            json!({"type": t, "x": x, "y": y, "button": "left", "clickCount": 1}),
        )
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn downloads_lists_a_saved_file() {
    let Some(chrome) = chrome() else { return };
    let base = fixture_server().await;
    let s = Session::start(&chrome, None).await;
    let net_state = net::session_net(&s.st).unwrap();
    let mut signals = net_state.downloads.subscribe();
    s.goto(&format!("{base}/download.html")).await;
    click(&s, "#dl-link").await;
    let downloads = poll(10, async || {
        let (code, v) = s.get("/downloads", &[]).await;
        assert_eq!(code, 200);
        let d = v["downloads"].as_array()?.clone();
        (!d.is_empty()).then_some(d)
    })
    .await
    .expect("a download was reported");
    let entry = downloads.last().unwrap();
    let path = entry["path"].as_str().unwrap();
    assert!(path.ends_with("meccha-download-test.txt"), "{entry}");
    assert!(Path::new(path).exists());
    assert_eq!(entry["bytes"], "meccha-download-test".len());
    // The click-handler callbacks (the actions package's download detection) saw it all.
    let mut kinds = Vec::new();
    while let Ok(sig) = signals.try_recv() {
        kinds.push(match sig {
            net::downloads::DownloadSignal::Start(v) => {
                assert_eq!(v["suggested_filename"], "meccha-download-test.txt");
                "start"
            }
            net::downloads::DownloadSignal::Progress(_) => "progress",
            net::downloads::DownloadSignal::Complete(v) => {
                assert_eq!(v["file_size"], "meccha-download-test".len());
                "complete"
            }
            net::downloads::DownloadSignal::FileDownloaded(_) => "file",
        });
    }
    assert_eq!(kinds.first(), Some(&"start"), "{kinds:?}");
    assert!(
        kinds.contains(&"complete") && kinds.contains(&"file"),
        "{kinds:?}"
    );
    s.stop().await;
}

#[tokio::test]
async fn upload_file_accepts_a_path_outside_data_and_project_dir() {
    let Some(chrome) = chrome() else { return };
    let base = fixture_server().await;
    let s = Session::start(&chrome, None).await;
    s.goto(&format!("{base}/upload.html")).await;
    let outside = tempfile::tempdir().unwrap();
    let payload = outside.path().join("xxe.svg");
    std::fs::write(&payload, "<svg/>").unwrap();
    let payload_s = payload.to_string_lossy().into_owned();
    let mut params = serde_json::Map::new();
    params.insert("index".into(), json!(1));
    params.insert("path".into(), json!(payload_s));
    let data_dir = s.st.paths.data_dir.clone();
    let project = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/browser");
    let allowed = net::downloads::upload_allowlist(&data_dir, &project, "upload_file", &params);
    let downloaded = net::session_net(&s.st)
        .unwrap()
        .downloads
        .downloaded_files();
    assert!(net::downloads::upload_path_available(
        &payload_s,
        &allowed,
        &downloaded
    ));
    // The file the allowlist admits really goes into the input.
    let page = s.inst.focused_page().await.unwrap();
    let doc = page.send("DOM.getDocument", json!({})).await.unwrap();
    let node = page
        .send(
            "DOM.querySelector",
            json!({"nodeId": doc["root"]["nodeId"], "selector": "#file-input"}),
        )
        .await
        .unwrap();
    page.send(
        "DOM.setFileInputFiles",
        json!({"files": [payload_s], "nodeId": node["nodeId"]}),
    )
    .await
    .unwrap();
    let (_, r) = s
        .js("document.getElementById('file-input').files[0].name")
        .await;
    assert_eq!(r["result"], "xxe.svg");
    s.stop().await;
}

// ---------------------------------------------------------------------------
// /frames, /js, /focus, /tabs

#[tokio::test]
async fn frames_js_focus_and_tabs() {
    let Some(chrome) = chrome() else { return };
    let base = fixture_server().await;
    let port = base.rsplit(':').next().unwrap().to_string();
    // Two registrable domains, so Chrome isolates the child into an OOPIF.
    let s = Session::start_with(
        &chrome,
        None,
        &["--host-resolver-rules=MAP site-a.test 127.0.0.1, MAP site-b.test 127.0.0.1"],
    )
    .await;
    let child = format!("http://site-b.test:{port}/frame_child.html");
    s.goto(&format!(
        "http://site-a.test:{port}/frames.html?child={child}"
    ))
    .await;
    let frames = poll(10, async || {
        let (code, v) = s.get("/frames", &[]).await;
        assert_eq!(code, 200, "{v}");
        let list = v.as_array()?.clone();
        list.iter()
            .any(|f| f["url"] == child.as_str() && f.get("target_id").is_some())
            .then_some(list)
    })
    .await
    .expect("the cross-origin frame is listed with its target id");
    assert!(frames[0]["url"].as_str().unwrap().contains("/frames.html"));
    assert_eq!(
        frames[0].as_object().unwrap().keys().collect::<Vec<_>>(),
        ["frame_id", "url", "name"]
    );
    let oopif = frames
        .iter()
        .find(|f| f["url"] == child.as_str())
        .unwrap()
        .clone();
    assert_eq!(oopif["frame_id"], oopif["target_id"]);

    // Main world: state persists across calls.
    assert_eq!(
        s.js("window.__meccha = 7; 1").await.1,
        json!({"ok": true, "result": 1})
    );
    assert_eq!(
        s.js("window.__meccha").await.1,
        json!({"ok": true, "result": 7})
    );
    assert_eq!(
        s.js("Promise.resolve({a: [1]})").await.1,
        json!({"ok": true, "result": {"a": [1]}})
    );
    let (code, thrown) = s.js("throw new Error('boom')").await;
    assert_eq!(code, 200);
    assert_eq!(thrown["ok"], false);
    assert!(
        thrown["error"]
            .as_str()
            .unwrap()
            .starts_with("{'exceptionId': "),
        "{thrown}"
    );
    assert!(thrown["error"].as_str().unwrap().chars().count() <= 300);
    // An isolated world inside the cross-origin frame (shares the DOM, not
    // the page's globals).
    let fid = oopif["frame_id"].as_str().unwrap();
    let r = s
        .call(Request::post(
            "/js",
            json!({"code": "[document.title, typeof window.__mecchaX]", "frame_id": fid}),
        ))
        .await;
    assert_eq!(
        r.json_value().unwrap(),
        &json!({"ok": true, "result": ["xorigin child", "undefined"]})
    );
    // target_id: that target's main world.
    let r = s
        .call(Request::post(
            "/js",
            json!({"code": "typeof window.__mecchaX", "target_id": fid}),
        ))
        .await;
    assert_eq!(
        r.json_value().unwrap(),
        &json!({"ok": true, "result": "object"})
    );
    // A same-process frame id answers on the tab's own session.
    let main_fid = frames[0]["frame_id"].as_str().unwrap();
    let r = s
        .call(Request::post(
            "/js",
            json!({"code": "location.pathname", "frame_id": main_fid}),
        ))
        .await;
    assert_eq!(
        r.json_value().unwrap(),
        &json!({"ok": true, "result": "/frames.html"})
    );
    // An unknown frame is the contract ValueError, through bounded_read's 500.
    let r = s
        .call(Request::post(
            "/js",
            json!({"code": "1", "frame_id": "NOPE"}),
        ))
        .await;
    assert_eq!(r.status, 500);
    assert_eq!(
        r.json_value().unwrap()["error"],
        "ValueError: unknown frame_id 'NOPE'; list frames via GET /frames"
    );
    // Body checks.
    let r = s.call(Request::post("/js", json!({"code": 5}))).await;
    assert_eq!(
        (r.status, r.json_value().unwrap().clone()),
        (
            400,
            json!({"ok": false, "error": "code (string) is required"})
        )
    );

    // /focus
    s.goto(&format!("{base}/focus.html")).await;
    // Chrome gives the autofocus with the first frame it draws, not with the load.
    poll(10, async || (s.get("/focus", &[]).await.1["node_name"] == "INPUT").then_some(())).await;
    let (code, f) = s.get("/focus", &[]).await;
    assert_eq!(code, 200);
    assert_eq!(
        f,
        json!({"node_name": "INPUT", "attributes": {"id": "target", "type": "text", "placeholder": "focused input"}, "text": null})
    );
    s.js("document.activeElement.blur()").await;
    assert_eq!(
        s.get("/focus", &[]).await.1,
        json!({"node_name": "BODY", "note": "nothing focused"})
    );

    // /tabs: engine order, last-4 ids, a new-tab page untitled.
    let first = s.inst.focused_page().await.unwrap();
    // The title a page gave itself, though Chrome pushes no change of it.
    s.js("document.title = 'retitled'").await;
    let second = s.inst.new_page(None).await.unwrap();
    let (code, tabs) = s.get("/tabs", &[]).await;
    assert_eq!(code, 200);
    let tabs = tabs.as_array().unwrap().clone();
    assert_eq!(tabs.len(), 2, "{tabs:?}");
    assert_eq!(tabs[0]["tab_id"], first.tab_id());
    assert_eq!(tabs[0]["title"], "retitled");
    assert_eq!(
        tabs[1],
        json!({"tab_id": second.tab_id(), "url": "about:blank", "title": ""})
    );
    s.stop().await;
}

// ---------------------------------------------------------------------------
// Security and about:blank watchdogs

/// A server of the files of `root`; `/api` is its own answer, and with
/// `writes` it puts something into every page.
async fn serve_folder(root: PathBuf, writes: bool) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let root = root.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = head.split_whitespace().nth(1).unwrap_or("/").split('?').next().unwrap().trim_start_matches('/').to_string();
                let kind = if path.ends_with(".js") { "text/javascript" } else if path.ends_with(".html") { "text/html" } else { "application/json" };
                let mut body = if path == "api" { Some(b"{}".to_vec()) } else { std::fs::read(root.join(&path)).ok() };
                if let (true, "text/html", Some(b)) = (writes, kind, body.as_mut()) {
                    b.extend(b"<script>1</script>");
                }
                let status = if body.is_some() { "200 OK" } else { "404 Not Found" };
                let body = body.unwrap_or_default();
                let head = format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n", body.len());
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(&body).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    format!("http://127.0.0.1:{port}")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_that_opens_only_over_its_server_is_told_once() {
    let Some(chrome) = chrome() else { return };
    let s = Session::start(&chrome, None).await;
    let dir = tempfile::tempdir().unwrap();
    let work = meccha_sys::path::canonicalize(dir.path()).unwrap();
    let write = |name: &str, text: &str| {
        let to = work.join(name);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::write(to, text).unwrap();
    };
    let page = |body: &str| format!("<!doctype html><meta charset=utf-8><title>\u{e9}</title>{body}");
    write("game/lib/three.js", "export const x = 1;");
    write("game/main.js", "import {x} from './lib/three.js'; document.title = 'runs';");
    write("game/index.html", &page("<script type=module src=main.js></script>"));
    write("game/inline.html", &page("<script src=plain.js></script><img src=none.png>"));
    write("game/plain.js", "1");
    write("game/fetch.html", &page("<script>fetch('data.json')</script>"));
    write("game/data.json", "{}");
    write("game/worker.html", &page("<script>new Worker('plain.js')</script>"));
    write("game/api.html", &page("<script type=module src=main.js></script><script>fetch('api')</script>"));
    let may = work.clone();
    net::files::allow(&s.st, Arc::new(move |p| p.starts_with(&may)));
    let base = serve_folder(work.join("game"), false).await;
    let above = serve_folder(work.clone(), false).await;
    let writes = serve_folder(work.join("game"), true).await;
    let look = async |url: String| {
        let served = net::from_disk::Served::watch(&s.inst);
        s.goto(&url).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let page = s.inst.focused_page().await.unwrap();
        served.from_disk(&s.st, &page, &work).await
    };
    // One with a server of its own is not judged.
    assert_eq!(look(format!("{base}/api.html")).await, None);
    assert_eq!(look(format!("{writes}/index.html")).await, None);
    assert_eq!(look(format!("{base}/inline.html")).await, None);

    s.js("localStorage.setItem('kept', '1')").await;
    let told = look(format!("{base}/index.html")).await.expect("modules do not come from disk");
    assert!(told.contains("index.html does not get main.js: Access to script from origin 'null' has been blocked by CORS policy: "), "{told}");
    // Nothing of it stays, and nothing of it is told as the page's.
    assert_eq!(s.js("document.title + localStorage.getItem('kept') + history.length").await.1["result"].as_str().map(|r| r.starts_with("runs1")), Some(true));
    assert_eq!(poll(5, async || s.inst.targets().iter().all(|t| !t.url.starts_with("file:")).then_some(())).await, Some(()), "the hidden page is gone: {:?}", s.inst.targets());
    let (_, console) = s.get("/console", &[]).await;
    assert!(!console.to_string().contains("file://"), "{console}");
    assert!(s.focused_url().await.starts_with("http://"));

    assert_eq!(look(format!("{base}/index.html")).await, None, "once");
    assert_eq!(look(format!("{above}/game/index.html")).await, None, "the same file at another address");
    write("game/index.html", &page("<script src=plain.js></script>"));
    assert_eq!(look(format!("{base}/index.html")).await, None);
    write("game/index.html", &page("<script type=module src=main.js></script>"));
    assert!(look(format!("{base}/index.html")).await.is_some(), "broken again");

    assert!(look(format!("{base}/fetch.html")).await.is_some_and(|t| t.contains("does not get data.json: Access to fetch from origin 'null'")));
    assert!(look(format!("{base}/worker.html")).await.is_some_and(|t| t.contains("does not get plain.js: ") && t.contains("cannot be accessed from origin 'null'")));
    s.stop().await;
}

#[tokio::test]
async fn the_page_log_says_why_the_browser_refused_a_file() {
    let Some(chrome) = chrome() else { return };
    let s = Session::start(&chrome, None).await;
    let dir = tempfile::tempdir().unwrap();
    let work = meccha_sys::path::canonicalize(dir.path()).unwrap();
    std::fs::write(work.join("mod.js"), "").unwrap();
    std::fs::write(work.join("index.html"), "<script type=module src=mod.js></script>").unwrap();
    let may = work.clone();
    net::files::allow(&s.st, Arc::new(move |p| p.starts_with(&may)));
    let at = |name: &str| format!("file://{}{}/{name}", if cfg!(windows) { "/" } else { "" }, meccha_sys::path::shown(&work));
    s.goto(&at("index.html")).await;
    let page = s.inst.focused_page().await.unwrap();
    for _ in 0..2 {
        // Asked again it says the same.
        let why = net::refused::why(&net::refused::log(&page).await, &at("mod.js")).expect("a reason");
        assert!(why.starts_with("Access to script from origin 'null' has been blocked by CORS policy: "), "{why}");
    }
    s.stop().await;
}

#[tokio::test]
async fn hostless_navigation_is_bounced_and_the_last_tab_is_replaced() {
    let Some(chrome) = chrome() else { return };
    let base = fixture_server().await;
    let s = Session::start(&chrome, None).await;
    // The first tab is about:blank: the start screen is on it.
    poll(5, async || {
        let t = s.js("document.title").await.1["result"]
            .as_str()?
            .to_string();
        (t == "Meccha").then_some(t)
    })
    .await
    .expect("the start screen titled the about:blank tab");

    // A file nobody allowed: Chrome never reads it, and the tab is sent to
    // about:blank.
    let file_url = format!("file://{}", fixtures().join("normal.html").display());
    let page = s.inst.focused_page().await.unwrap();
    assert!(page.navigate(&file_url).await.is_err_and(|e| e.to_string().contains("ERR_ACCESS_DENIED")));
    net::on_navigation_complete(&s.st, page.target_id(), &file_url).await;
    let url = poll(5, async || {
        let u = s.focused_url().await;
        (u == "about:blank").then_some(u)
    })
    .await;
    assert_eq!(url.as_deref(), Some("about:blank"));
    s.goto(&format!("{base}/normal.html")).await;
    assert!(s.focused_url().await.ends_with("/normal.html"));

    // Closing the last tab opens a fresh about:blank one.
    let only = s.inst.focused_page().await.unwrap();
    let old = only.target_id().to_string();
    only.close().await.unwrap();
    // browser-use opens it, then switches focus to it.
    let replacement = poll(10, async || {
        let t = s
            .inst
            .targets()
            .into_iter()
            .find(|t| t.is_page() && t.target_id != old && t.url == "about:blank")?;
        (s.inst.focused_target().as_deref() == Some(t.target_id.as_str())).then_some(t)
    })
    .await
    .unwrap_or_else(|| {
        panic!(
            "no focused replacement tab: {:?} focus {:?}",
            s.inst.targets(),
            s.inst.focused_target()
        )
    });
    assert_ne!(replacement.target_id, old);
    s.stop().await;
}

// ---------------------------------------------------------------------------
// test_browser_dead

#[tokio::test]
async fn dead_browser_is_reported_with_recovery() {
    let Some(chrome) = chrome() else { return };
    let base = fixture_server().await;
    let hardir = tempfile::tempdir().unwrap();
    let har = hardir
        .path()
        .join("dead.har")
        .to_string_lossy()
        .into_owned();
    let s = Session::start(&chrome, Some(har)).await;
    s.goto(&format!("{base}/widget.html")).await;
    assert_eq!(s.js("1 + 1").await.1, json!({"ok": true, "result": 2}));
    assert!(!s.st.session.lock().unwrap().browser_dead);

    // Kill the Chrome we spawned (only it, by pid).
    let pid = s.inst.pid();
    meccha_sys::proc::kill(pid as i32);
    tokio::time::timeout(Duration::from_secs(10), s.inst.wait_exit())
        .await
        .expect("exit noticed");
    tokio::time::sleep(Duration::from_millis(500)).await;

    for (method, path) in [
        ("POST", "/js"),
        ("GET", "/frames"),
        ("GET", "/focus"),
        ("GET", "/tabs"),
    ] {
        let req = if method == "POST" {
            Request::post(path, json!({"code": "1"}))
        } else {
            Request::get(path)
        };
        let r = s.call(req).await;
        let v = r.json_value().unwrap();
        assert_eq!(r.status, 500, "{path}: {v}");
        assert_eq!(v["ok"], false);
        assert_eq!(v["browser_dead"], true, "{path}: {v}");
        let m = v["message"].as_str().unwrap();
        assert!(
            m.starts_with(&format!(
                "{method} {path} failed: the browser behind this session is gone"
            )),
            "{m}"
        );
        assert!(m.contains("POST /stop") && m.contains("POST /start"), "{m}");
    }
    assert!(s.st.session.lock().unwrap().browser_dead);
    // Reads that need no browser still answer.
    assert_eq!(s.get("/console", &[]).await.0, 200);
    assert_eq!(s.get("/downloads", &[]).await.0, 200);
    let (code, f) = s
        .get("/fetch", &[("url", &format!("{base}/normal_data.json"))])
        .await;
    assert_eq!(code, 200);
    assert_eq!(f["ok"], false);
    assert!(
        f["error"]
            .as_str()
            .unwrap()
            .starts_with("browser session: "),
        "{f}"
    );

    // The documented recovery: /stop, /start, navigate.
    let mut s = s;
    s.restart(None).await;
    assert_ne!(s.inst.pid(), pid);
    s.goto(&format!("{base}/widget.html")).await;
    assert_eq!(s.js("2 + 2").await.1, json!({"ok": true, "result": 4}));
    assert!(!s.st.session.lock().unwrap().browser_dead);
    s.stop().await;
}
