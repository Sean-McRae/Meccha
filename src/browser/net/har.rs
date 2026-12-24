//! `HarRecorder`: browser-use 0.13.11's `HarRecordingWatchdog` as Pyris
//! configures it (`record_har_content='omit'`, `record_har_mode='full'`),
//! spec Part F §3.8 and Part C §6.1.
//!
//! - HTTPS only (case-insensitive `https://` prefix); `/favicon.ico` left
//!   out; one entry per `requestId` (a redirect chain collapses into one
//!   entry holding the last URL).
//! - Network and Page events from every session (browser-use registers one
//!   root callback per method); the focused tab gets `Network.enable` and
//!   `Page.enable` at start.
//! - Every finished request's body is fetched (`Network.getResponseBody`)
//!   only to measure `content.size`; no body text is written (omit mode),
//!   and there is no `postData` and no `request.resourceType`.
//! - Written with `json.dumps(indent=2, ensure_ascii=False)` to `<har>.tmp`,
//!   then renamed over `<har>`: on stop ([`HarRecorder::write_har`] from
//!   `net::on_session_stop`) and whenever `/apis` flushes it.

use super::super::cdp::{CdpClient, EventFilter};
use super::super::pyfmt;
use super::super::session::BrowserInstance;
use indexmap::IndexMap;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::task::JoinHandle;

/// `importlib_metadata.version('browser-use')` for the engine Pyris pins.
pub const CREATOR_VERSION: &str = "0.13.11";

/// The CDP events the watchdog registers (root callbacks).
pub const HAR_EVENTS: [&str; 7] = [
    "Network.requestWillBeSent",
    "Network.responseReceived",
    "Network.dataReceived",
    "Network.loadingFinished",
    "Network.loadingFailed",
    "Page.lifecycleEvent",
    "Page.frameNavigated",
];

/// browser-use `_HarEntryBuilder` (the fields omit mode reads).
#[derive(Debug, Clone, Default)]
struct Entry {
    frame_id: Option<String>,
    url: Option<String>,
    method: Option<String>,
    request_headers: IndexMap<String, String>,
    post_data: Option<String>,
    status: Option<Value>,
    status_text: Option<String>,
    response_headers: IndexMap<String, String>,
    mime_type: Option<String>,
    /// `len(encoded_data)` (latin-1 bytes of `dataReceived.data`).
    encoded_data: usize,
    failed: bool,
    ts_request: Option<f64>,
    wall_time_request: Option<f64>,
    ts_response: Option<f64>,
    ts_finished: Option<f64>,
    encoded_data_length: Option<i64>,
    /// `len(response_body)` once `getResponseBody` answered.
    response_body: Option<usize>,
    content_length: Option<i64>,
    protocol: Option<String>,
    server_ip_address: Option<Value>,
    server_port: Option<i64>,
    security_details: Option<Map<String, Value>>,
    transfer_size: Option<i64>,
}

/// One `_top_level_pages` record.
#[derive(Debug, Clone)]
struct PageInfo {
    title: String,
    started: Option<f64>,
    monotonic_start: Option<f64>,
    on_content_load: i64,
    on_load: i64,
}

#[derive(Debug, Default)]
struct HarData {
    entries: IndexMap<String, Entry>,
    pages: IndexMap<String, PageInfo>,
}

/// One session's HAR recording (browser-use `_har_recording_watchdog`,
/// which exists whenever the session has a `record_har_path`, enabled or
/// not).
pub struct HarRecorder {
    path: PathBuf,
    /// `(_browser_name, _browser_version)`: set only once recording was
    /// enabled; until then writing fails as browser-use's does (the
    /// attributes do not exist yet).
    browser: Option<(String, String)>,
    data: Arc<Mutex<HarData>>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for HarRecorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HarRecorder")
            .field("path", &self.path)
            .finish()
    }
}

/// `Path(str(p)).expanduser().resolve()` (non-strict).
pub fn resolve_path(raw: &str) -> PathBuf {
    let expanded = if raw == "~" {
        dirs::home_dir().unwrap_or_else(|| PathBuf::from(raw))
    } else if let Some(rest) = raw.strip_prefix("~/") {
        dirs::home_dir()
            .map(|h| h.join(rest))
            .unwrap_or_else(|| PathBuf::from(raw))
    } else {
        PathBuf::from(raw)
    };
    let abs = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir().unwrap_or_default().join(expanded)
    };
    // Collapse `.`/`..`, resolving symlinks of the part that exists.
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => {
                out.push(other);
                if let Ok(real) = std::fs::canonicalize(&out) {
                    out = real;
                }
            }
        }
    }
    out
}

/// `<har>.tmp` (`with_suffix(suffix + '.tmp')` is always the name + `.tmp`).
pub fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".tmp");
    path.with_file_name(name)
}

impl HarRecorder {
    /// `on_BrowserConnectedEvent` with `record_har_path=path`. Recording is
    /// enabled unless the HAR directory cannot be made or the focused tab
    /// refuses `Network.enable`/`Page.enable` ([`HarRecorder::is_enabled`]).
    pub async fn start(instance: &Arc<BrowserInstance>, path: &str) -> Arc<HarRecorder> {
        let path = resolve_path(path);
        let disabled = |path: PathBuf| {
            Arc::new(HarRecorder {
                path,
                browser: None,
                data: Arc::new(Mutex::new(HarData::default())),
                task: Mutex::new(None),
            })
        };
        if let Some(dir) = path.parent() {
            if let Err(e) = std::fs::create_dir_all(dir) {
                log::warn!("browser: HAR directory {}: {e}", dir.display());
                return disabled(path);
            }
        }
        let page = match instance.focused_page().await {
            Ok(p) => p,
            Err(e) => {
                log::warn!("browser: Failed to enable HAR recording: {e}");
                return disabled(path);
            }
        };
        // Subscribe before enabling so nothing slips between.
        let events = instance.cdp().subscribe(EventFilter::methods(HAR_EVENTS));
        for method in ["Network.enable", "Page.enable"] {
            if let Err(e) = page.send(method, Value::Null).await {
                log::warn!("browser: Failed to enable HAR recording: {e}");
                return disabled(path);
            }
        }
        // `Browser.getVersion` (asked once at launch): product, jsVersion.
        let v = instance.version();
        let s = |k: &str| v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
        let recorder = Arc::new(HarRecorder {
            path,
            browser: Some((
                s("product").unwrap_or("Chromium").to_string(),
                s("jsVersion").unwrap_or("").to_string(),
            )),
            data: Arc::new(Mutex::new(HarData::default())),
            task: Mutex::new(None),
        });
        let task = tokio::spawn(record(
            instance.cdp().clone(),
            events,
            recorder.data.clone(),
        ));
        *recorder.task.lock().unwrap() = Some(task);
        recorder
    }

    /// browser-use `_enabled`: the handlers are registered.
    pub fn is_enabled(&self) -> bool {
        self.browser.is_some()
    }

    /// The resolved HAR path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Stop listening (the data stays writable).
    pub fn stop(&self) {
        if let Some(t) = self.task.lock().unwrap().take() {
            t.abort();
        }
    }

    /// pyris engine: `_write_har()`.
    pub fn write_har(&self) -> std::io::Result<()> {
        let Some(obj) = self.har_object() else {
            return Err(std::io::Error::other(
                "'HarRecordingWatchdog' object has no attribute '_browser_name'",
            ));
        };
        // Meccha's security layer learns the credentials this capture holds
        // (headers, cookies), so transcripts show stand-ins wherever the
        // file is later read; the file is written exactly as recorded.
        crate::security::browser_capture(&obj);
        let text = py_json_indent(&obj, 2);
        let tmp = tmp_path(&self.path);
        std::fs::write(&tmp, text.as_bytes())?;
        std::fs::rename(&tmp, &self.path)
    }

    /// The HAR document as `_write_har` builds it (`None` before recording
    /// was enabled).
    pub fn har_object(&self) -> Option<Value> {
        let (browser_name, browser_version) = self.browser.as_ref()?;
        let data = self.data.lock().unwrap();
        let entries: Vec<Value> = data
            .entries
            .values()
            .filter(|e| include_entry(e))
            .map(|e| entry_json(e, &data.pages))
            .collect();
        let pages: Vec<Value> = data
            .pages
            .iter()
            .map(|(id, p)| {
                let mut timings = Map::new();
                if p.on_content_load >= 0 {
                    timings.insert("onContentLoad".into(), json!(p.on_content_load));
                }
                if p.on_load >= 0 {
                    timings.insert("onLoad".into(), json!(p.on_load));
                }
                json!({
                    "id": format!("page@{id}"),
                    "title": p.title,
                    "startedDateTime": p.started.map(iso_utc).unwrap_or_default(),
                    "pageTimings": timings,
                })
            })
            .collect();
        Some(json!({"log": {
            "version": "1.2",
            "creator": {"name": "browser-use", "version": CREATOR_VERSION},
            "browser": {"name": browser_name, "version": browser_version},
            "pages": pages,
            "entries": entries,
        }}))
    }

    /// Feed one event (tests; the recording task does this).
    #[cfg(test)]
    fn feed(&self, method: &str, params: &Value) {
        handle_event(&mut self.data.lock().unwrap(), method, params);
    }

    #[cfg(test)]
    fn for_test(path: PathBuf) -> HarRecorder {
        HarRecorder {
            path,
            browser: Some(("HeadlessChrome/130.0.0.0".into(), "13.0.245.16".into())),
            data: Arc::new(Mutex::new(HarData::default())),
            task: Mutex::new(None),
        }
    }
}

impl Drop for HarRecorder {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The recording task: browser-use's handlers run inline on its single
/// reader; here they run in order on this task, and the body fetch is
/// spawned exactly as browser-use spawns it.
async fn record(
    cdp: CdpClient,
    mut events: super::super::cdp::EventStream,
    data: Arc<Mutex<HarData>>,
) {
    while let Some(ev) = events.recv().await {
        let fetch_body = {
            let mut d = data.lock().unwrap();
            handle_event(&mut d, &ev.method, &ev.params)
        };
        if let Some(request_id) = fetch_body {
            let cdp = cdp.clone();
            let data = data.clone();
            let session = ev.session_id.clone();
            tokio::spawn(async move {
                let Ok(resp) = cdp
                    .send(
                        "Network.getResponseBody",
                        json!({"requestId": request_id}),
                        session.as_deref(),
                    )
                    .await
                else {
                    return;
                };
                let body = resp.get("body").and_then(Value::as_str).unwrap_or("");
                let len = if resp.get("base64Encoded").and_then(Value::as_bool) == Some(true) {
                    use base64::Engine as _;
                    match base64::engine::general_purpose::STANDARD.decode(body) {
                        Ok(b) => b.len(),
                        Err(_) => return,
                    }
                } else {
                    body.len()
                };
                if let Some(e) = data.lock().unwrap().entries.get_mut(&request_id) {
                    e.response_body = Some(len);
                }
            });
        }
    }
}

fn s_of(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::to_string)
}

fn f_of(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64)
}

/// `{k.lower(): str(v) for k, v in headers.items()}` (a later duplicate
/// keeps the first one's position, like a dict).
fn lower_headers(v: Option<&Value>) -> IndexMap<String, String> {
    let mut out = IndexMap::new();
    match v {
        Some(Value::Object(m)) => {
            for (k, v) in m {
                out.insert(k.to_lowercase(), pyfmt::py_str(v));
            }
        }
        Some(Value::Array(list)) => {
            for h in list.iter().filter_map(Value::as_object) {
                let name = h
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_lowercase();
                let value = match h.get("value") {
                    Some(v) if pyfmt::truthy(v) => pyfmt::py_str(v),
                    _ => String::new(),
                };
                out.insert(name, value);
            }
        }
        _ => {}
    }
    out
}

/// Python `int(text)` (surrounding whitespace, a sign, `_` between digits).
pub fn py_int_str(text: &str) -> Option<i64> {
    let t = text.trim();
    let (neg, digits) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || digits.contains("__")
        || !digits.chars().all(|c| c.is_ascii_digit() || c == '_')
    {
        return None;
    }
    let n: i64 = digits.replace('_', "").parse().ok()?;
    Some(if neg { -n } else { n })
}

/// `int(x)` of a JSON number (truncation), or of a numeric string.
fn int_of(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(pyfmt::py_int)),
        Value::String(s) => py_int_str(s),
        Value::Bool(b) => Some(*b as i64),
        _ => None,
    }
}

/// One CDP event into the builder. Returns the request id whose body must
/// be fetched (on `loadingFinished`).
fn handle_event(d: &mut HarData, method: &str, p: &Value) -> Option<String> {
    let request_id = p
        .get("requestId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    match method {
        "Network.requestWillBeSent" => {
            let req = p.get("request").cloned().unwrap_or(Value::Null);
            let url = s_of(req.get("url"));
            if !is_https(url.as_deref()) {
                return None;
            }
            let rid = request_id?;
            let e = d.entries.entry(rid).or_default();
            e.url = url.clone();
            e.method = s_of(req.get("method"));
            e.post_data = s_of(req.get("postData"));
            e.request_headers = lower_headers(req.get("headers"));
            e.frame_id = s_of(p.get("frameId"));
            e.ts_request = f_of(p.get("timestamp"));
            e.wall_time_request = f_of(p.get("wallTime"));
            let is_doc = p.get("type").and_then(Value::as_str) == Some("Document");
            let same_doc = p.get("isSameDocument").is_some_and(pyfmt::truthy);
            if is_doc && !same_doc {
                if let (Some(fid), Some(u)) = (e.frame_id.clone().filter(|f| !f.is_empty()), url) {
                    let (wall, mono) = (e.wall_time_request, e.ts_request);
                    match d.pages.get_mut(&fid) {
                        None => {
                            d.pages.insert(
                                fid,
                                PageInfo {
                                    title: u,
                                    started: wall,
                                    monotonic_start: mono,
                                    on_content_load: -1,
                                    on_load: -1,
                                },
                            );
                        }
                        Some(page) => {
                            if let Some(w) = wall.filter(|w| *w != 0.0) {
                                if page.started.is_none_or(|s| w < s) {
                                    page.started = Some(w);
                                    page.monotonic_start = mono;
                                }
                            }
                        }
                    }
                }
            }
            None
        }
        "Network.responseReceived" => {
            let rid = request_id?;
            let e = d.entries.get_mut(&rid)?;
            let resp = p.get("response").cloned().unwrap_or(Value::Null);
            e.status = resp.get("status").cloned();
            e.status_text = s_of(resp.get("statusText"));
            let headers = resp.get("headers");
            if let Some(h) = headers.filter(|h| pyfmt::truthy(h)) {
                let cl = match h {
                    Value::Object(m) => m
                        .get("content-length")
                        .filter(|v| pyfmt::truthy(v))
                        .or_else(|| m.get("Content-Length"))
                        .cloned(),
                    Value::Array(list) => list
                        .iter()
                        .find(|x| {
                            x.get("name")
                                .and_then(Value::as_str)
                                .is_some_and(|n| n.eq_ignore_ascii_case("content-length"))
                        })
                        .and_then(|x| x.get("value").cloned()),
                    _ => None,
                };
                if let Some(cl) = cl.filter(pyfmt::truthy) {
                    if let Some(n) = int_of(&cl) {
                        e.content_length = Some(n);
                    }
                }
            }
            e.response_headers = lower_headers(headers);
            e.mime_type = s_of(resp.get("mimeType"));
            e.ts_response = f_of(p.get("timestamp"));
            if let Some(proto) = resp.get("protocol").filter(|v| pyfmt::truthy(v)) {
                let raw = pyfmt::py_str(proto);
                let lower = raw.to_lowercase();
                e.protocol = Some(if lower == "h2" || lower.starts_with("http/2") {
                    "HTTP/2.0".into()
                } else if lower.starts_with("http/1.1") {
                    "HTTP/1.1".into()
                } else if lower.starts_with("http/1.0") {
                    "HTTP/1.0".into()
                } else {
                    raw.to_uppercase()
                });
            }
            e.server_ip_address = resp.get("remoteIPAddress").cloned();
            if let Some(port) = resp.get("remotePort").filter(|v| !v.is_null()) {
                if let Some(n) = int_of(port) {
                    e.server_port = Some(n);
                }
            }
            if let Some(Value::Object(sd)) =
                resp.get("securityDetails").filter(|v| pyfmt::truthy(v))
            {
                e.security_details = Some(sd.clone());
            }
            None
        }
        "Network.dataReceived" => {
            let rid = request_id?;
            let e = d.entries.get_mut(&rid)?;
            if let Some(data) = p.get("data").and_then(Value::as_str) {
                // `data.encode('latin1')`, skipped when it does not encode.
                if data.chars().all(|c| (c as u32) <= 0xff) {
                    e.encoded_data += data.chars().count();
                }
            }
            None
        }
        "Network.loadingFinished" => {
            let rid = request_id?;
            let e = d.entries.get_mut(&rid)?;
            e.ts_finished = f_of(p.get("timestamp"));
            if let Some(len) = p.get("encodedDataLength").filter(|v| !v.is_null()) {
                e.encoded_data_length = int_of(len);
                e.transfer_size = e.encoded_data_length;
            }
            Some(rid)
        }
        "Network.loadingFailed" => {
            if let Some(e) = request_id.and_then(|rid| d.entries.get_mut(&rid)) {
                e.failed = true;
            }
            None
        }
        "Page.lifecycleEvent" => {
            let fid = s_of(p.get("frameId")).filter(|s| !s.is_empty())?;
            let name = s_of(p.get("name")).filter(|s| !s.is_empty())?;
            let page = d.pages.get_mut(&fid)?;
            let start = page.monotonic_start?;
            let ts = f_of(p.get("timestamp"))?;
            let elapsed = pyfmt::py_round_int((ts - start) * 1000.0).max(0);
            match name.as_str() {
                "DOMContentLoaded" => page.on_content_load = elapsed,
                "load" => page.on_load = elapsed,
                _ => {}
            }
            None
        }
        "Page.frameNavigated" => {
            let frame = p.get("frame")?;
            let fid = s_of(frame.get("id"))?;
            let title = frame
                .get("name")
                .filter(|v| pyfmt::truthy(v))
                .or_else(|| frame.get("url"))
                .filter(|v| pyfmt::truthy(v))?;
            if let Some(page) = d.pages.get_mut(&fid) {
                page.title = pyfmt::py_str(title);
            }
            None
        }
        _ => None,
    }
}

fn is_https(url: Option<&str>) -> bool {
    url.is_some_and(|u| u.len() >= 8 && u.as_bytes()[..8].eq_ignore_ascii_case(b"https://"))
}

/// `_include_entry` in `full` mode.
fn include_entry(e: &Entry) -> bool {
    is_https(e.url.as_deref())
        && !e
            .url
            .as_deref()
            .unwrap_or("")
            .to_lowercase()
            .contains("/favicon.ico")
}

/// `_calc_headers_size`: latin-1 length of the lines + CRLF, `-1` when a
/// character does not encode.
fn headers_size(method_url: Option<(&str, &str)>, headers: &IndexMap<String, String>) -> i64 {
    fn latin1_len(s: &str) -> Option<i64> {
        s.chars()
            .try_fold(0i64, |n, c| ((c as u32) <= 0xff).then_some(n + 1))
    }
    let mut size = 0i64;
    if let Some((m, u)) = method_url.filter(|(m, u)| !m.is_empty() && !u.is_empty()) {
        match latin1_len(&format!("{m} {u} HTTP/1.1\r\n")) {
            Some(n) => size += n,
            None => return -1,
        }
    }
    for (k, v) in headers {
        match latin1_len(&format!("{k}: {v}\r\n")) {
            Some(n) => size += n,
            None => return -1,
        }
    }
    size + 2
}

/// `_calc_request_body_size`.
fn request_body_size(e: &Entry) -> i64 {
    if let Some(cl) = e
        .request_headers
        .get("content-length")
        .filter(|s| !s.is_empty())
    {
        return py_int_str(cl).unwrap_or(-1);
    }
    if let Some(pd) = e.post_data.as_deref().filter(|s| !s.is_empty()) {
        return pd.len() as i64;
    }
    match e.method.as_deref().map(str::to_uppercase).as_deref() {
        Some("GET") | Some("HEAD") => 0,
        _ => -1,
    }
}

fn header_list(h: &IndexMap<String, String>) -> Value {
    Value::Array(
        h.iter()
            .map(|(k, v)| json!({"name": k, "value": v}))
            .collect(),
    )
}

/// One `entries[]` object, key order as browser-use writes it.
fn entry_json(e: &Entry, pages: &IndexMap<String, PageInfo>) -> Value {
    let content_size = e.response_body.unwrap_or(e.encoded_data) as i64;
    let compression = match (e.content_length, e.encoded_data_length) {
        (Some(cl), Some(enc)) => (cl - enc).max(0),
        _ => 0,
    };
    let mut content = Map::new();
    content.insert(
        "mimeType".into(),
        json!(e.mime_type.clone().unwrap_or_default()),
    );
    content.insert("size".into(), json!(content_size));
    if content_size > 0 {
        content.insert("compression".into(), json!(compression));
    }
    let started = e.wall_time_request.map(iso_utc).unwrap_or_default();
    let wait = match (e.ts_request, e.ts_response) {
        (Some(a), Some(b)) => pyfmt::py_round_int((b - a) * 1000.0).max(0),
        _ => 0,
    };
    let receive = match (e.ts_response, e.ts_finished) {
        (Some(a), Some(b)) => pyfmt::py_round_int((b - a) * 1000.0).max(0),
        _ => 0,
    };
    let method = e
        .method
        .clone()
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| "GET".into());
    let url = e.url.clone().unwrap_or_default();
    let http_version = e
        .protocol
        .clone()
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "HTTP/1.1".into());
    let response_body_size = e
        .transfer_size
        .or(e.encoded_data_length)
        .unwrap_or(if content_size > 0 { content_size } else { -1 });
    let status = match &e.status {
        Some(v) if pyfmt::truthy(v) => v.clone(),
        _ => json!(0),
    };
    let mut response = json!({
        "status": status,
        "statusText": e.status_text.clone().unwrap_or_default(),
        "httpVersion": http_version,
        "headers": header_list(&e.response_headers),
        "cookies": [],
        "content": content,
        "redirectURL": "",
        "headersSize": headers_size(None, &e.response_headers),
        "bodySize": response_body_size,
    });
    if let Some(ts) = e.transfer_size {
        response["_transferSize"] = json!(ts);
    }
    let pageref = e
        .frame_id
        .as_ref()
        .filter(|f| pages.contains_key(*f))
        .map(|f| Value::String(format!("page@{f}")))
        .unwrap_or(Value::Null);
    let mut entry = json!({
        "startedDateTime": started,
        "time": wait + receive,
        "request": {
            "method": method,
            "url": url,
            "httpVersion": http_version,
            "headers": header_list(&e.request_headers),
            "queryString": [],
            "cookies": [],
            "headersSize": headers_size(Some((&method, &url)), &e.request_headers),
            "bodySize": request_body_size(e),
            "postData": null,
        },
        "response": response,
        "cache": {},
        "timings": {"dns": 0, "connect": 0, "ssl": 0, "send": 0, "wait": wait, "receive": receive},
        "pageref": pageref,
    });
    if let Some(ip) = e.server_ip_address.as_ref().filter(|v| pyfmt::truthy(v)) {
        entry["serverIPAddress"] = ip.clone();
    }
    if let Some(port) = e.server_port {
        entry["_serverPort"] = json!(port);
    }
    if let Some(sd) = e.security_details.as_ref().filter(|m| !m.is_empty()) {
        let mut filtered = Map::new();
        for k in ["protocol", "subjectName", "issuer", "validFrom", "validTo"] {
            if let Some(v) = sd.get(k) {
                filtered.insert(k.into(), v.clone());
            }
        }
        if !filtered.is_empty() {
            entry["_securityDetails"] = Value::Object(filtered);
        }
    }
    entry
}

/// `datetime.fromtimestamp(ts, tz=timezone.utc).isoformat()` with `+00:00`
/// as `Z` (microseconds rounded half to even; omitted when zero).
pub fn iso_utc(ts: f64) -> String {
    let mut secs = ts.trunc();
    let mut us = pyfmt::py_round_int(ts.fract() * 1e6);
    if us >= 1_000_000 {
        secs += 1.0;
        us -= 1_000_000;
    } else if us < 0 {
        secs -= 1.0;
        us += 1_000_000;
    }
    let Some(dt) = chrono::DateTime::from_timestamp(secs as i64, (us as u32) * 1000) else {
        return String::new();
    };
    if us == 0 {
        dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
    } else {
        dt.format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string()
    }
}

/// `json.dumps(v, indent=n, ensure_ascii=False)`.
pub fn py_json_indent(v: &Value, indent: usize) -> String {
    let mut out = String::new();
    write_indent(&mut out, v, indent, 0);
    out
}

fn escape_into(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_indent(out: &mut String, v: &Value, indent: usize, level: usize) {
    let pad = |out: &mut String, l: usize| {
        out.push('\n');
        out.push_str(&" ".repeat(indent * l));
    };
    match v {
        Value::Array(a) if a.is_empty() => out.push_str("[]"),
        Value::Object(o) if o.is_empty() => out.push_str("{}"),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                pad(out, level + 1);
                write_indent(out, x, indent, level + 1);
            }
            pad(out, level);
            out.push(']');
        }
        Value::Object(o) => {
            out.push('{');
            for (i, (k, x)) in o.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                pad(out, level + 1);
                escape_into(out, k);
                out.push_str(": ");
                write_indent(out, x, indent, level + 1);
            }
            pad(out, level);
            out.push('}');
        }
        Value::String(s) => escape_into(out, s),
        other => out.push_str(&pyfmt::py_json(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_times_like_python() {
        assert_eq!(iso_utc(0.0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_utc(1766484000.123456), "2025-12-23T10:00:00.123456Z");
        assert_eq!(iso_utc(1.5), "1970-01-01T00:00:01.500000Z");
        assert_eq!(iso_utc(1.9999996), "1970-01-01T00:00:02Z");
    }

    #[test]
    fn json_indent_like_python() {
        let v = json!({"a": [], "b": {}, "c": [1, 2.0, "é\u{1}"], "d": {"x": null}});
        assert_eq!(
            py_json_indent(&v, 2),
            "{\n  \"a\": [],\n  \"b\": {},\n  \"c\": [\n    1,\n    2.0,\n    \"é\\u0001\"\n  ],\n  \"d\": {\n    \"x\": null\n  }\n}"
        );
    }

    #[test]
    fn python_int() {
        assert_eq!(py_int_str(" 12 "), Some(12));
        assert_eq!(py_int_str("1_000"), Some(1000));
        assert_eq!(py_int_str("-3"), Some(-3));
        assert_eq!(py_int_str("1.5"), None);
        assert_eq!(py_int_str(""), None);
    }

    fn recorder() -> HarRecorder {
        HarRecorder::for_test(PathBuf::from("/nonexistent/x.har"))
    }

    #[test]
    fn https_only_and_entry_shape() {
        let r = recorder();
        r.feed(
            "Network.requestWillBeSent",
            &json!({"requestId": "1", "frameId": "F", "type": "Document", "timestamp": 10.0, "wallTime": 1766484000.5,
                    "request": {"url": "https://a.test/", "method": "GET", "headers": {"User-Agent": "UA", "Accept": "*/*"}}}),
        );
        r.feed(
            "Network.requestWillBeSent",
            &json!({"requestId": "2", "request": {"url": "http://plain.test/", "method": "GET", "headers": {}}}),
        );
        r.feed(
            "Network.requestWillBeSent",
            &json!({"requestId": "3", "frameId": "F", "timestamp": 10.1, "wallTime": 1766484000.6,
                    "request": {"url": "https://a.test/favicon.ico", "method": "GET", "headers": {}}}),
        );
        r.feed(
            "Network.requestWillBeSent",
            &json!({"requestId": "4", "frameId": "F", "timestamp": 10.2, "wallTime": 1766484000.7,
                    "request": {"url": "https://a.test/reset", "method": "GET", "headers": {}}}),
        );
        r.feed(
            "Network.responseReceived",
            &json!({"requestId": "1", "timestamp": 10.25,
                    "response": {"status": 200, "statusText": "OK", "mimeType": "text/html", "protocol": "h2",
                                 "headers": {"Content-Type": "text/html", "content-length": "100"},
                                 "remoteIPAddress": "127.0.0.1", "remotePort": 443,
                                 "securityDetails": {"protocol": "TLS 1.3", "issuer": "X", "cipher": "AES"}}}),
        );
        r.feed(
            "Network.loadingFinished",
            &json!({"requestId": "1", "timestamp": 10.5, "encodedDataLength": 80}),
        );
        r.feed("Network.loadingFailed", &json!({"requestId": "4"}));
        r.feed(
            "Page.lifecycleEvent",
            &json!({"frameId": "F", "name": "DOMContentLoaded", "timestamp": 10.3}),
        );
        r.feed(
            "Page.frameNavigated",
            &json!({"frame": {"id": "F", "url": "https://a.test/", "name": ""}}),
        );
        {
            let mut d = r.data.lock().unwrap();
            d.entries.get_mut("1").unwrap().response_body = Some(100);
        }
        let har = r.har_object().unwrap();
        let entries = har["log"]["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 2, "plain http and favicon are left out");
        let e = &entries[0];
        let keys: Vec<&str> = e.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "startedDateTime",
                "time",
                "request",
                "response",
                "cache",
                "timings",
                "pageref",
                "serverIPAddress",
                "_serverPort",
                "_securityDetails"
            ]
        );
        assert_eq!(e["startedDateTime"], "2025-12-23T10:00:00.500000Z");
        assert_eq!(e["time"], 500);
        assert_eq!(
            e["timings"],
            json!({"dns": 0, "connect": 0, "ssl": 0, "send": 0, "wait": 250, "receive": 250})
        );
        assert_eq!(
            e["request"]["headers"],
            json!([{"name": "user-agent", "value": "UA"}, {"name": "accept", "value": "*/*"}])
        );
        assert!(e["request"].get("resourceType").is_none());
        assert_eq!(e["request"]["postData"], Value::Null);
        assert_eq!(
            e["request"]["headersSize"],
            json!(
                "GET https://a.test/ HTTP/1.1\r\n".len()
                    + "user-agent: UA\r\n".len()
                    + "accept: */*\r\n".len()
                    + 2
            )
        );
        assert_eq!(e["request"]["bodySize"], 0);
        assert_eq!(e["response"]["httpVersion"], "HTTP/2.0");
        assert_eq!(
            e["response"]["content"],
            json!({"mimeType": "text/html", "size": 100, "compression": 20})
        );
        assert_eq!(e["response"]["bodySize"], 80);
        assert_eq!(e["response"]["_transferSize"], 80);
        assert_eq!(e["pageref"], "page@F");
        assert_eq!(
            e["_securityDetails"],
            json!({"protocol": "TLS 1.3", "issuer": "X"})
        );
        let failed = &entries[1];
        assert_eq!(failed["response"]["status"], 0);
        assert_eq!(
            failed["response"]["content"],
            json!({"mimeType": "", "size": 0})
        );
        assert_eq!(failed["response"]["bodySize"], -1);
        assert_eq!(failed["time"], 0);
        let page = &har["log"]["pages"][0];
        assert_eq!(
            page,
            &json!({"id": "page@F", "title": "https://a.test/", "startedDateTime": "2025-12-23T10:00:00.500000Z",
                                 "pageTimings": {"onContentLoad": 300}})
        );
        assert_eq!(
            har["log"]["creator"],
            json!({"name": "browser-use", "version": "0.13.11"})
        );
    }

    #[test]
    fn redirects_collapse_into_one_entry_and_writes_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let r = HarRecorder::for_test(dir.path().join("s.har"));
        for url in ["https://a.test/old", "https://a.test/new"] {
            r.feed(
                "Network.requestWillBeSent",
                &json!({"requestId": "7", "request": {"url": url, "method": "GET", "headers": {}}}),
            );
        }
        r.write_har().unwrap();
        let text = std::fs::read_to_string(dir.path().join("s.har")).unwrap();
        assert!(!dir.path().join("s.har.tmp").exists());
        let v: Value = serde_json::from_str(&text).unwrap();
        let entries = v["log"]["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["request"]["url"], "https://a.test/new");
        assert!(text.starts_with("{\n  \"log\": {\n    \"version\": \"1.2\","));
        assert_eq!(tmp_path(Path::new("/x/y")), PathBuf::from("/x/y.tmp"));
    }
}
