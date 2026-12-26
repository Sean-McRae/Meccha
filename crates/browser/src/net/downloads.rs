//! browser-use's `DownloadsWatchdog` as the contract configures it, `GET
//! /downloads`, and the upload allowlist.
//!
//! - Downloads land in `<data>/downloads` (`Browser.setDownloadBehavior`
//!   allow + `eventsEnabled`, sent at launch and again when the first tab
//!   is attached, as browser-use does).
//! - `Browser.downloadWillBegin` / `downloadProgress` drive the session's
//!   `downloaded_files` list, which `/downloads` reports.
//! - `auto_download_pdfs` is on (browser-use's default; the contract keeps it): a
//!   navigation-complete on a URL that looks like a PDF saves a copy through
//!   the page's own `fetch` (cache first).
//! - The network-sniffing auto-download (`Network.responseReceived` on the
//!   first tab) is live only when no HAR is recorded; with a HAR the HAR
//!   watchdog's callback replaces it (cdp_use keeps one per method).
//! - The direct start/progress/complete callbacks (for the actions package's click download
//!   detection) and `FileDownloadedEvent` are a broadcast of
//!   [`DownloadSignal`] ([`DownloadsWatchdog::subscribe`]).

use super::super::cdp::EventFilter;
use super::super::daemon_state::DaemonState;
use super::super::dispatch::{Request, Response};
use super::super::pyfmt;
use super::super::session::BrowserInstance;
use super::har::resolve_path;
use super::{no_session, report_provenance, session_net, ReadResult};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

/// `_NETWORK_DOWNLOAD_FILE_EXTENSIONS`.
const NETWORK_DOWNLOAD_FILE_EXTENSIONS: [&str; 20] = [
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "csv", "tsv", "txt", "json", "xml", "zip",
    "gz", "tar", "jpg", "jpeg", "png", "gif", "webp",
];

/// `_GENERIC_TEXT_ATTACHMENT_NAMES`.
const GENERIC_TEXT_ATTACHMENT_NAMES: [&str; 5] = ["f", "download", "response", "data", "callback"];

const UNWANTED_CONTENT_TYPES: [&str; 12] = [
    "image/",
    "video/",
    "audio/",
    "text/css",
    "text/javascript",
    "application/javascript",
    "application/x-javascript",
    "text/html",
    "application/json",
    "font/",
    "application/font",
    "application/x-font",
];

const UNWANTED_EXTENSIONS: [&str; 18] = [
    ".jpg", ".jpeg", ".png", ".gif", ".webp", ".svg", ".ico", ".css", ".js", ".woff", ".woff2",
    ".ttf", ".eot", ".mp4", ".webm", ".mp3", ".wav", ".ogg",
];

/// browser-use `FileDownloadedEvent`.
#[derive(Debug, Clone, PartialEq)]
pub struct FileDownloaded {
    pub guid: Option<String>,
    pub url: String,
    pub path: String,
    pub file_name: String,
    pub file_size: u64,
    pub file_type: Option<String>,
    pub mime_type: Option<String>,
    pub from_cache: bool,
    pub auto_download: bool,
}

/// What the watchdog tells the rest of the engine.
#[derive(Debug, Clone, PartialEq)]
pub enum DownloadSignal {
    /// The start callbacks' `download_info` (`{guid, url, suggested_filename,
    /// auto_download: False}`), also `DownloadStartedEvent`.
    Start(Value),
    /// The progress callbacks' `progress_info` (`{guid, received_bytes,
    /// total_bytes, state}`), also `DownloadProgressEvent`.
    Progress(Value),
    /// The complete callbacks' `complete_info` (`{guid, url, path, file_name,
    /// file_size, file_type, auto_download}`).
    Complete(Value),
    /// `FileDownloadedEvent` (the session adds `path` to `downloaded_files`).
    FileDownloaded(FileDownloaded),
}

#[derive(Debug, Clone)]
struct DlInfo {
    handled: bool,
}

#[derive(Default)]
struct DlState {
    initial_snapshot: HashSet<String>,
    downloads_info: HashMap<String, DlInfo>,
    pdf_viewer_cache: HashMap<String, bool>,
    session_pdf_urls: HashMap<String, String>,
    setup: bool,
    /// The tab `_setup_network_monitoring` ran for (the first one).
    network_monitored: Option<String>,
    detected_downloads: HashSet<String>,
    /// `BrowserSession._downloaded_files`.
    downloaded_files: Vec<String>,
}

/// One session's downloads watchdog.
pub struct DownloadsWatchdog {
    /// `browser_profile.downloads_path` as given.
    raw_dir: PathBuf,
    /// `Path(downloads_path).expanduser().resolve()`.
    dir: PathBuf,
    st: Mutex<DlState>,
    signals: broadcast::Sender<DownloadSignal>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

/// `str(Path(p))`: duplicate and trailing slashes and `.` parts dropped.
pub fn py_path_str(p: &Path) -> String {
    let normalized: PathBuf = p.components().collect();
    normalized.to_string_lossy().into_owned()
}

/// `Path(name).suffix` (`''` for `.bashrc`, `a.`, `a`).
pub fn path_suffix(name: &str) -> &str {
    let base = name.rsplit('/').next().unwrap_or(name);
    match base.rfind('.') {
        Some(i) if i > 0 && i + 1 < base.len() => &base[i..],
        _ => "",
    }
}

/// `os.path.splitext(name)`: `(root, ext)`, leading dots never start an
/// extension.
pub fn splitext(name: &str) -> (&str, &str) {
    let base_start = name.rfind('/').map_or(0, |i| i + 1);
    let base = &name[base_start..];
    let lead = base.len() - base.trim_start_matches('.').len();
    match base[lead..].rfind('.') {
        Some(i) => {
            let at = base_start + lead + i;
            (&name[..at], &name[at..])
        }
        None => (name, ""),
    }
}

/// `os.path.basename`.
pub fn basename(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// `DownloadsWatchdog._sanitize_download_filename`.
pub fn sanitize_download_filename(name: Option<&str>) -> String {
    let Some(name) = name.filter(|n| !n.is_empty()) else {
        return "download".into();
    };
    let name = name.replace('\0', "").replace('\\', "/");
    let last = basename(&name);
    if matches!(last, "" | "." | "..") {
        return "download".into();
    }
    last.to_string()
}

/// `urlparse(url).path` (query, fragment and `;params` of the last segment
/// removed).
pub fn urlparse_path(url: &str) -> String {
    let url: String = url
        .trim_start_matches(|c: char| c <= ' ')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\r' | '\n'))
        .collect();
    let mut scheme = "";
    let mut rest: &str = &url;
    if let Some(i) = url.find(':') {
        if i > 0
            && url.as_bytes()[0].is_ascii_alphabetic()
            && url[..i]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        {
            scheme = &url[..i];
            rest = &url[i + 1..];
        }
    }
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        rest = &after[end..];
    }
    let rest = rest.split('#').next().unwrap_or("");
    let path = rest.split('?').next().unwrap_or("");
    let uses_params = [
        "", "ftp", "hdl", "prospero", "http", "imap", "https", "shttp", "rtsp", "rtsps", "rtspu",
        "sip", "sips", "mms", "sftp", "tel",
    ];
    if uses_params.contains(&scheme.to_ascii_lowercase().as_str()) && path.contains(';') {
        let from = path.rfind('/').unwrap_or(0);
        if let Some(i) = path[from..].find(';') {
            return path[..from + i].to_string();
        }
    }
    path.to_string()
}

/// `_filename_from_content_disposition`: the first
/// `filename[^;=\n]*=(([\'"]).*?\2|[^;\n]*)`, quotes stripped.
pub fn filename_from_content_disposition(cd: &str) -> Option<String> {
    let mut from = 0;
    while let Some(i) = cd[from..].find("filename") {
        let start = from + i + "filename".len();
        let tail = &cd[start..];
        let stop = tail.find([';', '=', '\n']).unwrap_or(tail.len());
        if tail[stop..].starts_with('=') {
            let value = &tail[stop + 1..];
            let quoted = value
                .chars()
                .next()
                .filter(|c| *c == '"' || *c == '\'')
                .and_then(|q| {
                    let body = &value[1..];
                    let line_end = body.find('\n').unwrap_or(body.len());
                    body[..line_end].find(q).map(|j| &value[..j + 2])
                });
            let group = quoted.unwrap_or_else(|| {
                let end = value.find([';', '\n']).unwrap_or(value.len());
                &value[..end]
            });
            return Some(group.trim_matches(|c| c == '\'' || c == '"').to_string());
        }
        from = from + i + 1;
    }
    None
}

/// `_has_file_extension`.
fn has_file_extension(value: Option<&str>) -> bool {
    let Some(v) = value.filter(|v| !v.is_empty()) else {
        return false;
    };
    let p = if v.contains("://") {
        urlparse_path(v)
    } else {
        v.to_string()
    };
    let ext = path_suffix(&p).to_lowercase();
    NETWORK_DOWNLOAD_FILE_EXTENSIONS.contains(&ext.trim_start_matches('.'))
}

/// `_is_generic_text_attachment`.
fn is_generic_text_attachment(url: &str, content_type: &str, suggested: Option<&str>) -> bool {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if ![
        "text/plain",
        "application/json",
        "text/javascript",
        "application/javascript",
    ]
    .contains(&mime.as_str())
    {
        return false;
    }
    if has_file_extension(Some(url)) {
        return false;
    }
    let Some(s) = suggested.filter(|s| !s.is_empty()) else {
        return false;
    };
    let filename = basename(s).to_lowercase();
    let ext = path_suffix(&filename).to_string();
    let stem = &filename[..filename.len() - ext.len()];
    GENERIC_TEXT_ATTACHMENT_NAMES.contains(&stem)
        && ["", "txt", "json"].contains(&ext.trim_start_matches('.'))
}

/// `_should_auto_download_network_response`.
pub fn should_auto_download_network_response(
    url: &str,
    content_type: &str,
    is_pdf: bool,
    is_download_attachment: bool,
    suggested: Option<&str>,
) -> bool {
    if is_pdf {
        return true;
    }
    if !is_download_attachment {
        return false;
    }
    !is_generic_text_attachment(url, content_type, suggested)
}

/// `_check_url_for_pdf`.
pub fn check_url_for_pdf(url: &str) -> bool {
    if url.is_empty() {
        return false;
    }
    let u = url.to_lowercase();
    u.contains(".pdf")
        || [
            "content-type=application/pdf",
            "content-type=application%2fpdf",
            "mimetype=application/pdf",
            "type=application/pdf",
        ]
        .iter()
        .any(|p| u.contains(p))
}

/// `_is_chrome_pdf_viewer_url`.
pub fn is_chrome_pdf_viewer_url(url: &str) -> bool {
    let u = url.to_lowercase();
    (u.contains("chrome-extension://") && u.contains("pdf"))
        || (u.starts_with("chrome://") && u.contains("pdf"))
}

/// `_is_path_contained`.
fn is_path_contained(path: &Path, dir: &Path) -> bool {
    let (p, d) = (
        resolve_path(&path.to_string_lossy()),
        resolve_path(&dir.to_string_lossy()),
    );
    p == d || p.starts_with(&d)
}

/// The `f'{base} ({n}){ext}'` name free in `existing`.
fn unique_name(filename: &str, existing: &HashSet<String>) -> String {
    if !existing.contains(filename) {
        return filename.to_string();
    }
    let (base, ext) = splitext(filename);
    let mut n = 1;
    while existing.contains(&format!("{base} ({n}){ext}")) {
        n += 1;
    }
    format!("{base} ({n}){ext}")
}

fn list_names(dir: &Path) -> HashSet<String> {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// `.get(k, default)` of a string field.
fn s_or(v: &Value, k: &str, default: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => default.to_string(),
        Some(other) => pyfmt::py_str(other),
    }
}

/// `int(event.get(k, 0))`.
fn int_or_zero(v: &Value, k: &str) -> i64 {
    match v.get(k) {
        Some(Value::Number(n)) => n
            .as_i64()
            .unwrap_or_else(|| pyfmt::py_int(n.as_f64().unwrap_or(0.0))),
        _ => 0,
    }
}

impl DownloadsWatchdog {
    pub fn new(downloads_path: PathBuf) -> Self {
        let dir = resolve_path(&downloads_path.to_string_lossy());
        DownloadsWatchdog {
            raw_dir: downloads_path,
            dir,
            st: Mutex::new(DlState::default()),
            signals: broadcast::channel(256).0,
            tasks: Mutex::new(Vec::new()),
        }
    }

    /// The resolved downloads directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Start, progress, complete and file-downloaded signals.
    pub fn subscribe(&self) -> broadcast::Receiver<DownloadSignal> {
        self.signals.subscribe()
    }

    /// `BrowserSession.downloaded_files`.
    pub fn downloaded_files(&self) -> Vec<String> {
        self.st.lock().unwrap().downloaded_files.clone()
    }

    fn signal(&self, s: DownloadSignal) {
        let _ = self.signals.send(s);
    }

    /// Dispatch `FileDownloadedEvent`; `BrowserSession.on_FileDownloadedEvent`
    /// tracks the path.
    fn file_downloaded(&self, ev: FileDownloaded) {
        {
            let mut st = self.st.lock().unwrap();
            if !ev.path.is_empty() && !st.downloaded_files.contains(&ev.path) {
                st.downloaded_files.push(ev.path.clone());
            }
        }
        self.signal(DownloadSignal::FileDownloaded(ev));
    }

    /// The actions package (additive): `event_bus.dispatch(FileDownloadedEvent(...))` from
    /// outside the watchdog (`_handle_print_button_click`'s PDF).
    pub fn dispatch_file_downloaded(&self, ev: FileDownloaded) {
        self.file_downloaded(ev);
    }

    /// browser-use: `on_BrowserLaunchEvent` (mkdir + snapshot of what is
    /// already there).
    pub fn on_browser_launch(&self) {
        let _ = std::fs::create_dir_all(&self.dir);
        let mut st = self.st.lock().unwrap();
        if let Ok(rd) = std::fs::read_dir(&self.dir) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if e.path().is_file() && !name.starts_with('.') {
                    st.initial_snapshot.insert(name);
                }
            }
        }
    }

    /// `on_BrowserStoppedEvent`: end the handler tasks.
    pub fn stop(&self) {
        for t in self.tasks.lock().unwrap().drain(..) {
            t.abort();
        }
    }

    fn add_task(&self, t: JoinHandle<()>) {
        let mut tasks = self.tasks.lock().unwrap();
        tasks.retain(|t| !t.is_finished());
        tasks.push(t);
    }

    /// browser-use: `attach_to_target` (from `on_TabCreatedEvent`): the
    /// browser-level download setup, once per session, and the first tab's
    /// network monitoring.
    pub async fn attach_to_target(
        self: &Arc<Self>,
        instance: &Arc<BrowserInstance>,
        target_id: &str,
    ) {
        if self.st.lock().unwrap().setup {
            return;
        }
        let r = instance
            .cdp()
            .send(
                "Browser.setDownloadBehavior",
                json!({"behavior": "allow", "downloadPath": self.dir.to_string_lossy(), "eventsEnabled": true}),
                None,
            )
            .await;
        match r {
            Ok(_) => {
                let events = instance.cdp().subscribe(EventFilter::methods([
                    "Browser.downloadWillBegin",
                    "Browser.downloadProgress",
                ]));
                let me = Arc::downgrade(self);
                self.add_task(tokio::spawn(download_events(me, events)));
                self.st.lock().unwrap().setup = true;
            }
            Err(e) => log::warn!(
                "browser: Failed to set up CDP download listener for target {target_id}: {e}"
            ),
        }
        // `_setup_network_monitoring` (auto_download_pdfs is on): the tab is
        // remembered here; `enable_network_sniffing` registers the callback
        // when no HAR callback replaces it. (Network is already enabled on
        // every tab by the core.)
        let mut st = self.st.lock().unwrap();
        if st.network_monitored.is_none() {
            st.network_monitored = Some(target_id.to_string());
        }
    }

    /// The `Network.responseReceived` callback of `_setup_network_monitoring`.
    pub fn enable_network_sniffing(self: &Arc<Self>, instance: &Arc<BrowserInstance>) {
        if self.st.lock().unwrap().network_monitored.is_none() {
            return;
        }
        let events = instance
            .cdp()
            .subscribe(EventFilter::method("Network.responseReceived"));
        let me = Arc::downgrade(self);
        let inst = Arc::downgrade(instance);
        self.add_task(tokio::spawn(sniff_responses(me, inst, events)));
    }

    /// `download_will_begin_handler`.
    fn on_download_will_begin(self: &Arc<Self>, ev: &Value) {
        let guid = s_or(ev, "guid", "");
        let url = s_or(ev, "url", "");
        let suggested = match ev.get("suggestedFilename") {
            None => sanitize_download_filename(Some("download")),
            Some(Value::String(s)) => sanitize_download_filename(Some(s)),
            Some(_) => sanitize_download_filename(None),
        };
        self.st
            .lock()
            .unwrap()
            .downloads_info
            .insert(guid.clone(), DlInfo { handled: false });
        let info = json!({"guid": guid, "url": url, "suggested_filename": suggested, "auto_download": false});
        self.signal(DownloadSignal::Start(info));
        let me = self.clone();
        let task = tokio::spawn(async move { me.handle_cdp_download(guid, url).await });
        self.add_task(task);
    }

    /// `download_progress_handler`.
    fn on_download_progress(&self, ev: &Value) {
        let guid = s_or(ev, "guid", "");
        let state = s_or(ev, "state", "");
        let progress = json!({
            "guid": guid,
            "received_bytes": int_or_zero(ev, "receivedBytes"),
            "total_bytes": int_or_zero(ev, "totalBytes"),
            "state": state,
        });
        self.signal(DownloadSignal::Progress(progress));
        if state != "completed" {
            return;
        }
        let file_path = ev
            .get("filePath")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty());
        if let Some(fp) = file_path {
            self.track_download(fp, Some(&guid));
            self.mark_handled(&guid);
            return;
        }
        // No filePath: the first new non-hidden file of more than 4 bytes.
        let found = {
            let mut st = self.st.lock().unwrap();
            let mut found = None;
            if let Ok(rd) = std::fs::read_dir(&self.dir) {
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let p = e.path();
                    if p.is_file()
                        && !name.starts_with('.')
                        && !st.initial_snapshot.contains(&name)
                        && std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0) > 4
                    {
                        st.initial_snapshot.insert(name);
                        found = Some(p);
                        break;
                    }
                }
            }
            found
        };
        if let Some(p) = found {
            self.track_download(&p.to_string_lossy(), None);
            self.mark_handled(&guid);
        }
    }

    fn mark_handled(&self, guid: &str) {
        if let Some(i) = self.st.lock().unwrap().downloads_info.get_mut(guid) {
            i.handled = true;
        }
    }

    /// browser-use: `_track_download`.
    fn track_download(&self, file_path: &str, guid: Option<&str>) {
        let path = PathBuf::from(file_path);
        let Ok(meta) = std::fs::metadata(&path) else {
            log::warn!("browser: Downloaded file not found: {file_path}");
            return;
        };
        let p = py_path_str(&path);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let ext = path_suffix(&name)
            .to_lowercase()
            .trim_start_matches('.')
            .to_string();
        let file_type = (!ext.is_empty()).then_some(ext);
        self.signal(DownloadSignal::Complete(json!({
            "guid": guid, "url": p, "path": p, "file_name": name, "file_size": meta.len(),
            "file_type": file_type, "auto_download": false,
        })));
        self.file_downloaded(FileDownloaded {
            guid: guid.map(str::to_string),
            url: p.clone(),
            path: p,
            file_name: name,
            file_size: meta.len(),
            file_type: None,
            mime_type: None,
            from_cache: false,
            auto_download: false,
        });
    }

    /// browser-use: `_handle_cdp_download` (local browser): poll the
    /// directory every 5 s for up to 20 s.
    async fn handle_cdp_download(self: Arc<Self>, guid: String, url: String) {
        let max_wait = Duration::from_secs(20);
        let start = tokio::time::Instant::now();
        while start.elapsed() < max_wait {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let mut found: Option<(PathBuf, u64)> = None;
            let mut seen_new = false;
            {
                let mut st = self.st.lock().unwrap();
                if let Ok(rd) = std::fs::read_dir(&self.dir) {
                    for e in rd.flatten() {
                        let name = e.file_name().to_string_lossy().into_owned();
                        let p = e.path();
                        if p.is_file()
                            && !name.starts_with('.')
                            && !st.initial_snapshot.contains(&name)
                        {
                            st.initial_snapshot.insert(name);
                            seen_new = true;
                            if let Ok(m) = std::fs::metadata(&p) {
                                if m.len() > 4 {
                                    found = Some((p, m.len()));
                                }
                            }
                            break;
                        }
                    }
                }
            }
            if !seen_new {
                continue;
            }
            if let Some((p, size)) = found {
                let handled = self
                    .st
                    .lock()
                    .unwrap()
                    .downloads_info
                    .get(&guid)
                    .is_some_and(|i| i.handled);
                if handled {
                    return;
                }
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let ext = path_suffix(&name)
                    .to_lowercase()
                    .trim_start_matches('.')
                    .to_string();
                self.file_downloaded(FileDownloaded {
                    guid: Some(guid.clone()),
                    url: url.clone(),
                    path: py_path_str(&p),
                    file_name: name,
                    file_size: size,
                    file_type: (!ext.is_empty()).then_some(ext),
                    mime_type: None,
                    from_cache: false,
                    auto_download: false,
                });
            }
            self.mark_handled(&guid);
            return;
        }
        log::warn!("browser: Download did not complete within 20 seconds");
    }

    /// browser-use: `on_NavigationCompleteEvent`.
    pub async fn on_navigation_complete(
        &self,
        instance: &Arc<BrowserInstance>,
        target_id: &str,
        url: &str,
    ) {
        self.st.lock().unwrap().pdf_viewer_cache.remove(url);
        if self.check_for_pdf_viewer(instance, target_id)
            && self
                .trigger_pdf_download(instance, target_id)
                .await
                .is_none()
        {
            log::warn!("browser: PDF download failed for {url}");
        }
    }

    /// browser-use: `check_for_pdf_viewer` (URL patterns only, cached).
    fn check_for_pdf_viewer(&self, instance: &BrowserInstance, target_id: &str) -> bool {
        let Some(target) = instance
            .registry()
            .get(target_id)
            .filter(|t| t.session_id.is_some())
        else {
            return false;
        };
        let page_url = target.url;
        let mut st = self.st.lock().unwrap();
        if let Some(c) = st.pdf_viewer_cache.get(&page_url) {
            return *c;
        }
        let is_pdf = check_url_for_pdf(&page_url) || is_chrome_pdf_viewer_url(&page_url);
        st.pdf_viewer_cache.insert(page_url, is_pdf);
        is_pdf
    }

    /// browser-use: `trigger_pdf_download`.
    async fn trigger_pdf_download(
        &self,
        instance: &Arc<BrowserInstance>,
        target_id: &str,
    ) -> Option<String> {
        let session = instance.session_for_target(target_id)?;
        let cdp = instance.cdp();
        let r = cdp
            .send_timeout(
                "Runtime.evaluate",
                json!({"expression": PDF_URL_JS, "returnByValue": true}),
                Some(&session),
                Duration::from_secs(5),
            )
            .await
            .ok()?;
        let pdf_url = r
            .pointer("/result/value/url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if pdf_url.is_empty() {
            log::warn!("browser: Could not determine PDF URL for download");
            return None;
        }
        let mut filename = basename(pdf_url.split('?').next().unwrap_or("")).to_string();
        if filename.is_empty() || !filename.ends_with(".pdf") {
            filename = basename(&urlparse_path(&pdf_url)).to_string();
            if filename.is_empty() {
                filename = "document.pdf".into();
            }
            if !filename.ends_with(".pdf") {
                filename.push_str(".pdf");
            }
        }
        if let Some(existing) = self.st.lock().unwrap().session_pdf_urls.get(&pdf_url) {
            return Some(existing.clone());
        }
        let _ = std::fs::create_dir_all(&self.raw_dir);
        let final_name = unique_name(&filename, &list_names(&self.raw_dir));
        let expr = PDF_FETCH_JS.replace(
            "{escaped_pdf_url}",
            &pyfmt::py_json(&Value::String(pdf_url.clone())),
        );
        let r = cdp
            .send_timeout(
                "Runtime.evaluate",
                json!({"expression": expr, "awaitPromise": true, "returnByValue": true}),
                Some(&session),
                Duration::from_secs(10),
            )
            .await;
        let r = match r {
            Ok(r) => r,
            Err(e) => {
                log::warn!("browser: Failed to auto-download PDF from {pdf_url}: {e}");
                return None;
            }
        };
        let value = r.pointer("/result/value").cloned().unwrap_or(Value::Null);
        let bytes = value_bytes(&value)?;
        let _ = std::fs::create_dir_all(&self.raw_dir);
        let download_path = self.raw_dir.join(&final_name);
        if !is_path_contained(&download_path, &self.raw_dir) {
            log::error!(
                "browser: Refusing to write PDF outside downloads_dir: {}",
                download_path.display()
            );
            return None;
        }
        if std::fs::write(&download_path, &bytes).is_err() || !download_path.exists() {
            log::error!(
                "browser: Failed to write PDF file to: {}",
                download_path.display()
            );
            return None;
        }
        let path = download_path.to_string_lossy().into_owned();
        self.st
            .lock()
            .unwrap()
            .session_pdf_urls
            .insert(pdf_url.clone(), path.clone());
        let response_size = value
            .get("responseSize")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        self.file_downloaded(FileDownloaded {
            guid: None,
            url: pdf_url,
            path: path.clone(),
            file_name: final_name,
            file_size: response_size,
            file_type: Some("pdf".into()),
            mime_type: Some("application/pdf".into()),
            from_cache: value.get("fromCache").is_some_and(pyfmt::truthy),
            auto_download: true,
        });
        Some(path)
    }

    /// browser-use: `download_file_from_url` (network-sniffed downloads).
    async fn download_file_from_url(
        &self,
        instance: &Arc<BrowserInstance>,
        url: &str,
        target_id: &str,
        content_type: Option<&str>,
        suggested: Option<&str>,
    ) -> Option<String> {
        {
            let mut st = self.st.lock().unwrap();
            if let Some(existing) = st.session_pdf_urls.get(url).cloned() {
                if Path::new(&existing).exists() {
                    return Some(existing);
                }
                st.session_pdf_urls.remove(url);
            }
        }
        let session = instance.session_for_target(target_id)?;
        let filename = match suggested.filter(|s| !s.is_empty()) {
            Some(s) => sanitize_download_filename(Some(s)),
            None => {
                let f = basename(url.split('?').next().unwrap_or("")).to_string();
                if f.is_empty() || !f.contains('.') {
                    if content_type.is_some_and(|c| c.contains("pdf")) {
                        "document.pdf".into()
                    } else {
                        "download".into()
                    }
                } else {
                    f
                }
            }
        };
        let _ = std::fs::create_dir_all(&self.raw_dir);
        let final_name = unique_name(&filename, &list_names(&self.raw_dir));
        let expr = URL_FETCH_JS.replace(
            "{escaped_url}",
            &pyfmt::py_json(&Value::String(url.to_string())),
        );
        let r = instance
            .cdp()
            .send_timeout(
                "Runtime.evaluate",
                json!({"expression": expr, "awaitPromise": true, "returnByValue": true}),
                Some(&session),
                Duration::from_secs(15),
            )
            .await
            .ok()?;
        let value = r.pointer("/result/value").cloned().unwrap_or(Value::Null);
        let bytes = value_bytes(&value)?;
        let download_path = self.raw_dir.join(&final_name);
        if !is_path_contained(&download_path, &self.raw_dir) {
            return None;
        }
        std::fs::write(&download_path, &bytes).ok()?;
        let size = std::fs::metadata(&download_path).ok()?.len();
        let ext = path_suffix(&final_name)
            .to_lowercase()
            .trim_start_matches('.')
            .to_string();
        let mime = content_type
            .filter(|c| !c.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("application/{ext}"));
        let path = download_path.to_string_lossy().into_owned();
        self.st
            .lock()
            .unwrap()
            .session_pdf_urls
            .insert(url.to_string(), path.clone());
        self.file_downloaded(FileDownloaded {
            guid: None,
            url: url.to_string(),
            path: path.clone(),
            file_name: final_name,
            file_size: size,
            file_type: (!ext.is_empty()).then_some(ext),
            mime_type: Some(mime),
            from_cache: false,
            auto_download: true,
        });
        Some(path)
    }
}

/// `bytes(result['data'])` when `data` is a non-empty list of bytes.
fn value_bytes(value: &Value) -> Option<Vec<u8>> {
    let data = value.get("data")?.as_array().filter(|a| !a.is_empty())?;
    data.iter()
        .map(|b| b.as_u64().filter(|b| *b < 256).map(|b| b as u8))
        .collect()
}

/// The CDP download events, handled in order.
async fn download_events(me: Weak<DownloadsWatchdog>, mut events: super::super::cdp::EventStream) {
    while let Some(ev) = events.recv().await {
        let Some(me) = me.upgrade() else { return };
        match ev.method.as_str() {
            "Browser.downloadWillBegin" => me.on_download_will_begin(&ev.params),
            "Browser.downloadProgress" => me.on_download_progress(&ev.params),
            _ => {}
        }
    }
}

/// `on_response_received` of `_setup_network_monitoring`.
async fn sniff_responses(
    me: Weak<DownloadsWatchdog>,
    inst: Weak<BrowserInstance>,
    mut events: super::super::cdp::EventStream,
) {
    while let Some(ev) = events.recv().await {
        let (Some(me), Some(inst)) = (me.upgrade(), inst.upgrade()) else {
            return;
        };
        let Some(session) = ev.session_id.as_deref() else {
            continue;
        };
        let Some(target) = inst.registry().by_session(session) else {
            continue;
        };
        if me.st.lock().unwrap().network_monitored.as_deref() != Some(target.target_id.as_str()) {
            continue;
        }
        let response = ev.params.get("response").cloned().unwrap_or(Value::Null);
        let url = s_or(&response, "url", "");
        let content_type = s_or(&response, "mimeType", "").to_lowercase();
        let headers: HashMap<String, Value> = response
            .get("headers")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .map(|(k, v)| (k.to_lowercase(), v.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let request_type = s_or(&ev.params, "type", "");
        if !url.starts_with("http") || request_type == "Fetch" || request_type == "XHR" {
            continue;
        }
        let is_pdf = content_type.contains("application/pdf");
        let cd = headers
            .get("content-disposition")
            .map(pyfmt::py_str)
            .unwrap_or_default()
            .to_lowercase();
        let is_attachment = cd.contains("attachment");
        if UNWANTED_CONTENT_TYPES
            .iter()
            .any(|p| content_type.starts_with(p))
        {
            continue;
        }
        let url_lower = url.to_lowercase();
        let url_lower = url_lower.split('?').next().unwrap_or("");
        if UNWANTED_EXTENSIONS.iter().any(|e| url_lower.ends_with(e)) {
            continue;
        }
        if !(is_pdf || is_attachment) {
            continue;
        }
        let suggested = filename_from_content_disposition(&cd);
        if !should_auto_download_network_response(
            &url,
            &content_type,
            is_pdf,
            is_attachment,
            suggested.as_deref(),
        ) {
            continue;
        }
        {
            let mut st = me.st.lock().unwrap();
            if let Some(existing) = st.session_pdf_urls.get(&url).cloned() {
                if Path::new(&existing).exists() {
                    continue;
                }
                st.session_pdf_urls.remove(&url);
            }
            if !st.detected_downloads.insert(url.clone()) {
                continue;
            }
        }
        let target_id = target.target_id.clone();
        let me2 = me.clone();
        let task = tokio::spawn(async move {
            if me2
                .download_file_from_url(
                    &inst,
                    &url,
                    &target_id,
                    Some(&content_type),
                    suggested.as_deref(),
                )
                .await
                .is_none()
            {
                log::warn!("browser: Failed to download: {url}");
            }
            me2.st.lock().unwrap().detected_downloads.remove(&url);
        });
        me.add_task(task);
    }
}

/// `trigger_pdf_download`'s URL probe.
const PDF_URL_JS: &str = r#"
				(() => {
					// For Chrome's PDF viewer, the actual URL is in window.location.href
					// The embed element's src is often "about:blank"
					const embedElement = document.querySelector('embed[type="application/x-google-chrome-pdf"]') ||
										document.querySelector('embed[type="application/pdf"]');
					if (embedElement) {
						// Chrome PDF viewer detected - use the page URL
						return { url: window.location.href };
					}
					// Fallback to window.location.href anyway
					return { url: window.location.href };
				})()
				"#;

/// `trigger_pdf_download`'s cache-first fetch.
const PDF_FETCH_JS: &str = r#"
					(async () => {
						try {
							// Use fetch with cache: 'force-cache' to prioritize cached version
							const response = await fetch({escaped_pdf_url}, {
								cache: 'force-cache'
							});
							if (!response.ok) {
								throw new Error(`HTTP error! status: ${response.status}`);
							}
							const blob = await response.blob();
							const arrayBuffer = await blob.arrayBuffer();
							const uint8Array = new Uint8Array(arrayBuffer);

							// Check if served from cache
							const fromCache = response.headers.has('age') ||
											 !response.headers.has('date');

							return {
								data: Array.from(uint8Array),
								fromCache: fromCache,
								responseSize: uint8Array.length,
								transferSize: response.headers.get('content-length') || 'unknown'
							};
						} catch (error) {
							throw new Error(`Fetch failed: ${error.message}`);
						}
					})()
					"#;

/// `download_file_from_url`'s fetch.
const URL_FETCH_JS: &str = r#"
				(async () => {
					try {
						const response = await fetch({escaped_url}, {
							cache: 'force-cache'
						});
						if (!response.ok) {
							throw new Error(`HTTP error! status: ${response.status}`);
						}
						const blob = await response.blob();
						const arrayBuffer = await blob.arrayBuffer();
						const uint8Array = new Uint8Array(arrayBuffer);

						return {
							data: Array.from(uint8Array),
							responseSize: uint8Array.length
						};
					} catch (error) {
						throw new Error(`Fetch failed: ${error.message}`);
					}
				})()
				"#;

pub async fn downloads(state: Arc<DaemonState>, _req: Request) -> ReadResult {
    if state.instance().is_none() {
        return Ok(no_session());
    }
    let paths = session_net(&state)
        .map(|n| n.downloads.downloaded_files())
        .unwrap_or_default();
    let out: Vec<Value> = paths
        .iter()
        .map(|p| {
            let size = std::fs::metadata(p).ok().map(|m| m.len());
            json!({"path": p, "bytes": size})
        })
        .collect();
    report_provenance(&state, "GET /downloads", paths);
    Ok(Response::ok(json!({"downloads": out})))
}

// ---------------------------------------------------------------------------
// Upload allowlist (`_dispatch_single`, browser-use `upload_file`)

/// `glob.glob(str(dir / '**' / '*'), recursive=True)`: every non-hidden
/// entry below `dir`, files and directories, hidden directories not
/// entered.
pub fn glob_recursive(dir: &Path) -> Vec<String> {
    walkdir::WalkDir::new(dir)
        .follow_links(true)
        .min_depth(1)
        .into_iter()
        .filter_entry(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .flatten()
        .map(|e| e.path().to_string_lossy().into_owned())
        .collect()
}

/// `os.path.abspath(os.path.expanduser(str(path)))`.
pub fn abspath_expanduser(raw: &str) -> String {
    if cfg!(windows) && meccha_sys::path::is_rooted(raw) {
        return meccha_sys::path::spelled(raw);
    }
    let expanded = if raw == "~" || raw.starts_with("~/") {
        match dirs::home_dir() {
            Some(h) => format!("{}{}", h.to_string_lossy().trim_end_matches('/'), &raw[1..]),
            None => raw.to_string(),
        }
    } else {
        raw.to_string()
    };
    let joined = if expanded.starts_with('/') {
        expanded
    } else {
        format!(
            "{}/{}",
            std::env::current_dir()
                .unwrap_or_default()
                .to_string_lossy(),
            expanded
        )
    };
    // normpath: `.` and empty parts dropped, `..` pops (never above `/`).
    let mut parts: Vec<&str> = Vec::new();
    for part in joined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    let lead = if joined.starts_with("//") && !joined.starts_with("///") {
        "//"
    } else {
        "/"
    };
    format!("{lead}{}", parts.join("/"))
}

/// the `available_file_paths` allowlist `_dispatch_single` builds
/// for every action: everything under `DATA_DIR` and `PROJECT_DIR`, plus
/// the one file an `upload_file` call names (that path is the trust
/// boundary: the caller may upload any file it crafted).
pub fn upload_allowlist(
    data_dir: &Path,
    project_dir: &Path,
    action: &str,
    params: &serde_json::Map<String, Value>,
) -> Vec<String> {
    let mut allowed = glob_recursive(data_dir);
    allowed.extend(glob_recursive(project_dir));
    if action == "upload_file" {
        if let Some(p) = params.get("path").filter(|p| pyfmt::truthy(p)) {
            allowed.push(abspath_expanduser(&pyfmt::py_str(p)));
        }
    }
    allowed
}

/// browser-use `upload_file`'s first check: `path` is in
/// `available_file_paths` or in the session's `downloaded_files`. (The
/// FileSystem fallback belongs to the action itself.)
pub fn upload_path_available(path: &str, available: &[String], downloaded: &[String]) -> bool {
    if available.iter().chain(downloaded).any(|a| a == path) {
        return true;
    }
    if !cfg!(windows) {
        return false;
    }
    // Windows has several spellings of one file: short names (RUNNER~1),
    // either slash, any case.
    let asked = meccha_sys::path::spelled(path);
    let name = meccha_sys::path::last_part(&asked).to_lowercase();
    available.iter().chain(downloaded).any(|a| meccha_sys::path::last_part(a).to_lowercase() == name && meccha_sys::path::spelled(a) == asked)
}

/// browser-use's refusal text for a path that is not available.
pub fn upload_not_available_message(path: &str) -> String {
    format!(
        "File path {path} is not available. To fix: The user must add this file path to the \
         available_file_paths parameter when creating the Agent. Example: Agent(task=\"...\", llm=llm, \
         browser=browser, available_file_paths=[\"{path}\"])"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filenames_like_python() {
        assert_eq!(sanitize_download_filename(None), "download");
        assert_eq!(sanitize_download_filename(Some("a\\b\\..")), "download");
        assert_eq!(
            sanitize_download_filename(Some("../../etc/pass\0wd")),
            "passwd"
        );
        assert_eq!(sanitize_download_filename(Some("x.txt")), "x.txt");
        assert_eq!(splitext("a.tar.gz"), ("a.tar", ".gz"));
        assert_eq!(splitext(".bashrc"), (".bashrc", ""));
        assert_eq!(splitext("..a.b"), ("..a", ".b"));
        assert_eq!(path_suffix("a."), "");
        assert_eq!(path_suffix(".txt"), "");
        assert_eq!(path_suffix("r.TXT"), ".TXT");
        let existing: HashSet<String> = ["r.pdf", "r (1).pdf"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(unique_name("r.pdf", &existing), "r (2).pdf");
        assert_eq!(unique_name("q.pdf", &existing), "q.pdf");
        assert_eq!(meccha_sys::path::shown(py_path_str(Path::new("/a//b/./c/"))), "/a/b/c");
    }

    #[test]
    fn url_rules() {
        assert_eq!(urlparse_path("https://h/a/b.pdf;x=1?q#f"), "/a/b.pdf");
        assert_eq!(urlparse_path("https://h"), "");
        assert!(check_url_for_pdf("https://h/x.PDF?a"));
        assert!(check_url_for_pdf("https://h/x?type=application/pdf"));
        assert!(!check_url_for_pdf("https://h/pdfs/"));
        assert!(is_chrome_pdf_viewer_url(
            "chrome-extension://mhjfbmdgcfjbbpaeojofohoefgiehjai/pdf"
        ));
        assert_eq!(
            filename_from_content_disposition("attachment; filename=\"report.csv\"; size=3")
                .as_deref(),
            Some("report.csv")
        );
        assert_eq!(
            filename_from_content_disposition("attachment; filename*=utf-8''r%20.txt").as_deref(),
            Some("utf-8''r%20.txt")
        );
        assert_eq!(
            filename_from_content_disposition("attachment; filename=a.txt").as_deref(),
            Some("a.txt")
        );
        assert_eq!(
            filename_from_content_disposition("attachment; filename=\"open").as_deref(),
            Some("open")
        );
        assert_eq!(filename_from_content_disposition("inline"), None);
        assert!(!should_auto_download_network_response(
            "https://h/api",
            "application/json",
            false,
            true,
            Some("data.json")
        ));
        assert!(should_auto_download_network_response(
            "https://h/api.json",
            "application/json",
            false,
            true,
            Some("data.json")
        ));
        assert!(should_auto_download_network_response(
            "https://h/r",
            "text/plain",
            false,
            true,
            Some("report.txt")
        ));
        assert!(should_auto_download_network_response(
            "https://h/r",
            "",
            true,
            false,
            None
        ));
    }

    #[test]
    fn upload_allowlist_names_the_one_file() {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(data.path().join("sub/.hidden")).unwrap();
        std::fs::write(data.path().join("sub/a.txt"), "a").unwrap();
        std::fs::write(data.path().join("sub/.hidden/h.txt"), "h").unwrap();
        std::fs::write(data.path().join(".dot"), "d").unwrap();
        let outside = tempfile::tempdir().unwrap();
        let payload = outside.path().join("xxe.svg");
        std::fs::write(&payload, "<svg/>").unwrap();
        let payload_s = payload.to_string_lossy().into_owned();
        let mut params = serde_json::Map::new();
        params.insert("index".into(), json!(3));
        params.insert("path".into(), json!(payload_s));
        let allowed = upload_allowlist(data.path(), project.path(), "upload_file", &params);
        let sub = data.path().join("sub").to_string_lossy().into_owned();
        assert!(allowed.contains(&sub));
        assert!(allowed.contains(&data.path().join("sub").join("a.txt").to_string_lossy().into_owned()));
        assert!(!allowed
            .iter()
            .any(|a| a.contains(".hidden") || a.ends_with(".dot")));
        assert!(upload_path_available(&payload_s, &allowed, &[]));
        // Other actions do not widen the list.
        let other = upload_allowlist(data.path(), project.path(), "click", &params);
        assert!(!upload_path_available(&payload_s, &other, &[]));
        assert!(upload_path_available(
            &payload_s,
            &other,
            std::slice::from_ref(&payload_s)
        ));
        assert!(upload_not_available_message("/x")
            .starts_with("File path /x is not available. To fix:"));
        assert!(cfg!(windows) || abspath_expanduser("/a/./b/../c") == "/a/c");
    }
}
