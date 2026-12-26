//! Whether a page looked at over a server of this computer opens from disk too.
//!
//! A page made in the working folder is often looked at through a small server
//! started for that, and then opened by a double click. Chrome loads less from
//! disk: modules, `fetch` and workers are refused there. Nothing in a look
//! through the server shows it, and the page then stands there without a word.
//! So where such a look loaded files of that kind, the same page is opened
//! from disk as well, in a hidden tab of a place of its own, until it is known
//! whether they came. What Chrome says there is told, once.
//!
//! Only for a page that is nothing but files: what the server sent is what
//! lies in the folder. One with a server of its own is not opened by itself.

use super::super::cdp::{Event, EventFilter, EventStream};
use super::super::daemon_state::DaemonState;
use super::super::session::{BrowserInstance, Page};
use super::{files, refused};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use url::Url;

/// Longest wait for the files; what is not known by then is not told.
const PATIENCE: Duration = Duration::from_millis(1500);
/// After the first refusal, for those that come with it.
const TOGETHER: Duration = Duration::from_millis(30);
/// Folders looked through for the one that is served.
const FOLDERS: usize = 2000;
const DEEP: usize = 4;
/// Copies of one page looked into.
const LIKE: usize = 16;

#[derive(Default, Debug)]
struct Load {
    url: String,
    method: String,
    kind: String,
    /// Asked for in a way Chrome allows only within one site, which files are not.
    strict: bool,
    status: Option<i64>,
    /// Bytes of the file itself, where the answer says so.
    length: Option<u64>,
}

/// What pages asked for since it was opened.
pub struct Served(EventStream);

/// What is known of a page, by its file.
#[derive(Default)]
struct Known(Mutex<HashMap<PathBuf, Seen>>);

#[derive(Default, Clone)]
struct Seen {
    /// The files that may be refused. One kept by Chrome comes without its headers later.
    strict: BTreeSet<String>,
    refused: bool,
}

fn s<'a>(v: &'a Value, path: &str) -> &'a str {
    v.pointer(path).and_then(Value::as_str).unwrap_or("")
}

fn header<'a>(headers: &'a Value, name: &str) -> Option<&'a str> {
    headers.as_object()?.iter().find(|(k, _)| k.eq_ignore_ascii_case(name))?.1.as_str()
}

impl Served {
    pub fn watch(inst: &Arc<BrowserInstance>) -> Served {
        Served(inst.cdp().subscribe(EventFilter::methods(["Network.requestWillBeSent", "Network.requestWillBeSentExtraInfo", "Network.responseReceived", "Network.webSocketCreated"])))
    }

    /// The document `page` shows, then what it loaded. `None` where it did not
    /// load one, or talks to its server.
    fn loads(&mut self, page: &Page) -> Option<Vec<Load>> {
        let mut order: Vec<String> = Vec::new();
        let mut loads: HashMap<String, Load> = HashMap::new();
        let mut talks = false;
        while let Some(Event { method, params: p, session_id }) = self.0.try_recv() {
            if session_id.as_deref() != Some(page.session_id()) {
                continue;
            }
            let id = s(&p, "/requestId").to_string();
            match method.as_str() {
                "Network.requestWillBeSent" => {
                    if s(&p, "/type") == "Document" && s(&p, "/frameId") == page.target_id() {
                        // Another document: what the last one loaded is over.
                        let strict = loads.remove(&id).is_some_and(|l| l.strict);
                        order.clear();
                        loads.clear();
                        talks = false;
                        loads.insert(id.clone(), Load { strict, ..Load::default() });
                    }
                    let load = loads.entry(id.clone()).or_default();
                    load.url = s(&p, "/request/url").to_string();
                    load.method = s(&p, "/request/method").to_string();
                    load.kind = s(&p, "/type").to_string();
                    if !order.contains(&id) {
                        order.push(id);
                    }
                }
                "Network.requestWillBeSentExtraInfo" => {
                    let of = |name: &str| header(&p["headers"], name).unwrap_or("");
                    // A font is let through, and a frame is a page of its own.
                    let strict = matches!(of("sec-fetch-mode"), "cors" | "same-origin") && !matches!(of("sec-fetch-dest"), "document" | "iframe" | "frame" | "font");
                    loads.entry(id).or_default().strict = strict;
                }
                "Network.responseReceived" => {
                    let load = loads.entry(id).or_default();
                    let headers = &p["response"]["headers"];
                    load.status = p.pointer("/response/status").and_then(Value::as_i64);
                    load.length = header(headers, "content-length").filter(|_| header(headers, "content-encoding").is_none()).and_then(|n| n.parse().ok());
                }
                _ => talks = true,
            }
        }
        let loads: Vec<Load> = order.iter().filter_map(|id| loads.remove(id)).collect();
        (!talks && loads.first().is_some_and(|l| l.kind == "Document")).then_some(loads)
    }

    /// What Chrome refuses of the page now shown when its file is opened from
    /// disk, where that is news.
    pub async fn from_disk(mut self, state: &Arc<DaemonState>, page: &Page, folder: &Path) -> Option<String> {
        let loads = self.loads(page)?;
        let shown = Url::parse(&loads.first()?.url).ok()?;
        if !matches!(shown.scheme(), "http" | "https") || super::super::capture::still::local(shown.as_str()).is_none() {
            return None;
        }
        let maybe = |l: &Load| l.strict || matches!(l.kind.as_str(), "Fetch" | "XHR");
        let known = state.ext::<Known>();
        let before = |file: &Path| known.0.lock().unwrap().get(file).cloned();
        if !loads.iter().skip(1).any(maybe) && known.0.lock().unwrap().is_empty() {
            return None;
        }
        let (path, folder, length) = (shown.path().to_string(), folder.to_path_buf(), loads.first()?.length);
        let maybe_it = tokio::task::spawn_blocking(move || Site::all(&path, &folder, length)).await.ok()?;
        if maybe_it.is_empty() {
            return None;
        }
        let sent = sent(&shown).await?;
        let (site, file) = maybe_it.into_iter().find(|(_, file)| std::fs::read(file).is_ok_and(|b| b == sent))?;
        let seen = before(&file).unwrap_or_default();
        let mut strict = BTreeSet::new();
        for load in loads.iter().skip(1) {
            let Ok(url) = Url::parse(&load.url) else { continue };
            if url.origin() != shown.origin() || url.path() == "/favicon.ico" {
                continue;
            }
            let at = site.file(&url)?;
            if !same(load, &at) {
                return None;
            }
            if at.is_file() && (maybe(load) || seen.strict.contains(at.to_str()?)) {
                strict.insert(at.to_str()?.to_string());
            }
        }
        if strict == seen.strict {
            return None;
        }
        let refused = if strict.is_empty() { Vec::new() } else { tokio::time::timeout(2 * PATIENCE, refused_from_disk(state, page.instance(), &file, &strict)).await.ok()?? };
        known.0.lock().unwrap().insert(file.clone(), Seen { strict, refused: !refused.is_empty() });
        let (first, why) = refused.first().filter(|_| !seen.refused)?;
        let name = |f: &str| Path::new(f).strip_prefix(file.parent().unwrap_or(&file)).map_or(f.to_string(), |p| p.display().to_string());
        let more = if refused.len() > 1 { format!(" and {} more", refused.len() - 1) } else { String::new() };
        Some(format!("The page came from a server here. Opened from disk, as by a double click, {} does not get {}{more}: {why}", file.display(), name(first)))
    }
}

/// The document as its server sends it. Not asked of the page: one that
/// draws all it can answers late.
async fn sent(url: &Url) -> Option<Vec<u8>> {
    let client = reqwest::Client::builder().no_proxy().timeout(Duration::from_millis(500)).build().ok()?;
    let answer = client.get(url.clone()).send().await.ok().filter(|r| r.status().is_success())?;
    answer.bytes().await.ok().map(|b| b.to_vec())
}

/// Whether what the server answered is what lies in the folder.
fn same(load: &Load, at: &Path) -> bool {
    let there = std::fs::metadata(at).ok().filter(|m| m.is_file());
    load.method == "GET"
        && match (load.status, there) {
            (None, _) => true,
            (Some(404), None) => true,
            (Some(200 | 206 | 304), Some(m)) => load.status != Some(200) || load.length.is_none_or(|n| n == m.len()),
            _ => false,
        }
}

/// Where the addresses of a server lie on disk.
struct Site {
    /// The address of the folder served, without the site, ending in `/`.
    under: String,
    base: Url,
}

impl Site {
    /// The sites in `folder` that have a page at `path`, of this length where
    /// it is known: the folder itself or one above it, then those in it.
    fn all(path: &str, folder: &Path, length: Option<u64>) -> Vec<(Site, PathBuf)> {
        let Ok(folder) = meccha_sys::path::canonicalize(folder) else { return Vec::new() };
        let page = if path.ends_with('/') { format!("{path}index.html") } else { path.to_string() };
        let at = |dir: &Path, under: &str| {
            let site = Site { under: under.to_string(), base: Url::from_directory_path(dir).ok()? };
            let file = site.place(page.strip_prefix(under)?)?;
            std::fs::metadata(&file).ok().filter(|m| m.is_file() && length.is_none_or(|n| n == m.len()))?;
            Some((site, file))
        };
        let within = walkdir::WalkDir::new(&folder)
            .min_depth(1)
            .max_depth(DEEP)
            .into_iter()
            .filter_entry(|e| e.file_type().is_dir() && !e.file_name().to_str().is_none_or(|n| n.starts_with('.') || n == "node_modules"))
            .take(FOLDERS)
            .filter_map(Result::ok)
            .filter_map(|e| at(e.path(), "/"));
        page.match_indices('/').filter_map(|(i, _)| at(&folder, &page[..=i])).chain(within).take(LIKE).collect()
    }

    fn place(&self, rest: &str) -> Option<PathBuf> {
        // `./` keeps a name with a colon from being read as a scheme.
        self.base.join(&format!("./{rest}")).ok()?.to_file_path().ok()
    }

    fn file(&self, url: &Url) -> Option<PathBuf> {
        let at = self.place(url.path().strip_prefix(self.under.as_str())?)?;
        Some(if url.path().ends_with('/') { at.join("index.html") } else { at })
    }
}

/// A hidden page in a place of its own; both are gone when it is dropped.
struct Aside {
    inst: Arc<BrowserInstance>,
    place: String,
    page: Option<Page>,
}

impl Drop for Aside {
    fn drop(&mut self) {
        let (inst, place, page) = (self.inst.clone(), std::mem::take(&mut self.place), self.page.take());
        tokio::spawn(async move {
            // The place does not take a hidden page with it.
            if let Some(page) = page {
                let _ = inst.cdp().send("Target.closeTarget", json!({"targetId": page.target_id()}), None).await;
            }
            let _ = inst.cdp().send("Target.disposeBrowserContext", json!({"browserContextId": place}), None).await;
        });
    }
}

/// Open `file` from disk and say which of `wanted` Chrome refused, and why.
/// `None` when that did not come out.
async fn refused_from_disk(state: &Arc<DaemonState>, inst: &Arc<BrowserInstance>, file: &Path, wanted: &BTreeSet<String>) -> Option<Vec<(String, String)>> {
    let address = |f: &Path| Url::from_file_path(f).ok().map(String::from);
    let url = address(file)?;
    if !files::may_open(state, &url) {
        return None;
    }
    let wanted: HashMap<String, &String> = wanted.iter().filter_map(|f| Some((address(Path::new(f))?, f))).collect();
    let cdp = inst.cdp();
    let place = cdp.send("Target.createBrowserContext", Value::Null, None).await.ok()?;
    let mut aside = Aside { inst: inst.clone(), place: s(&place, "/browserContextId").to_string(), page: None };
    let page = inst.hidden_page(&aside.place).await.ok()?;
    aside.page = Some(page.clone());
    cdp.set_aside(page.session_id());
    // It reads no other files than the page itself may.
    files::guard(cdp, page.session_id()).await;
    let mut events = page.subscribe(EventFilter::methods(["Network.requestWillBeSent", "Network.loadingFinished", "Network.loadingFailed", "Runtime.exceptionThrown", "Runtime.consoleAPICalled", "Page.loadEventFired"]));
    // A worker is refused with an exception, not with a failed request.
    for domain in ["Page.enable", "Network.enable", "Runtime.enable"] {
        page.send(domain, Value::Null).await.ok()?;
    }
    page.send("Page.navigate", json!({"url": url})).await.ok()?;
    let mut asked: HashMap<String, String> = HashMap::new();
    let mut open: BTreeSet<&String> = wanted.keys().collect();
    let mut refused: Vec<(String, String)> = Vec::new();
    let mut until = Instant::now() + PATIENCE;
    while !open.is_empty() {
        let Ok(Some(ev)) = tokio::time::timeout(until.saturating_duration_since(Instant::now()), events.recv()).await else { break };
        let p = &ev.params;
        let of = asked.get(s(p, "/requestId")).filter(|u| wanted.contains_key(*u)).cloned();
        match ev.method.as_str() {
            "Network.requestWillBeSent" => {
                // The address in the page may carry a `?v=2`.
                let bare = s(p, "/request/url").split(['?', '#']).next().unwrap_or("").to_string();
                asked.insert(s(p, "/requestId").to_string(), bare);
            }
            "Network.loadingFinished" => {
                of.map(|u| open.remove(&u));
            }
            "Network.loadingFailed" => {
                if let Some(u) = of.filter(|u| open.remove(u)) {
                    if p.get("corsErrorStatus").is_some() {
                        refused.push((u, String::new()));
                        until = until.min(Instant::now() + TOGETHER);
                    }
                }
            }
            // Nothing more is asked for by itself.
            "Page.loadEventFired" => until = until.min(Instant::now() + 5 * TOGETHER),
            _ => {
                let said = match ev.method.as_str() {
                    "Runtime.exceptionThrown" => s(p, "/exceptionDetails/exception/description").to_string(),
                    _ => p["args"].as_array().into_iter().flatten().map(|a| a["description"].as_str().or(a["value"].as_str()).unwrap_or("")).collect::<Vec<_>>().join(" "),
                };
                if let Some(u) = wanted.keys().find(|u| said.contains(&format!("'{u}")) && said.contains("cannot be accessed from origin")) {
                    if open.remove(u) {
                        refused.push((u.clone(), said.lines().next().unwrap_or("").to_string()));
                        until = until.min(Instant::now() + TOGETHER);
                    }
                }
            }
        }
    }
    if refused.is_empty() && !open.is_empty() {
        return None;
    }
    let log = if refused.iter().any(|(_, why)| why.is_empty()) { refused::log(&page).await } else { Vec::new() };
    let told = refused.into_iter().filter_map(|(u, why)| {
        let why = if why.is_empty() { refused::why(&log, &u)? } else { why };
        Some((wanted[&u].clone(), why))
    });
    Some(told.collect())
}
