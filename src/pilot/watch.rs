//! What an action sets off: requests and their failures, script errors,
//! dialogs, downloads, new tabs and navigations, and when the page has come
//! to rest after it.
//!
//! A [`Watch`] is opened before the action. [`Watch::settle`] then returns
//! as soon as the page is quiet (nothing changing the document, no request
//! the action started still open, no navigation under way) instead of after
//! a fixed wait, and within a bound on pages that never are.

use crate::browser::cdp::{Event, EventFilter, EventStream};
use crate::browser::net::downloads::DownloadSignal;
use crate::browser::input::dialogs;
use crate::browser::input::ground::Ground;
use crate::browser::net::{self};
use crate::browser::pyfmt::py_str;
use crate::browser::session::{BrowserInstance, EvalOptions, Page};
use crate::browser::daemon_state::DaemonState;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

/// The document must hold still this long.
const QUIET_MS: u64 = 120;
/// A page that keeps changing by itself is not waited for longer.
pub const RESTLESS: Duration = Duration::from_millis(900);
/// Longest wait for requests the action started.
const REQUESTS: Duration = Duration::from_secs(4);
/// Longest wait for the page an action went to.
const NAVIGATION: Duration = Duration::from_secs(10);
/// Longest wait for a download to finish.
const DOWNLOAD: Duration = Duration::from_secs(30);
/// Response text quoted for a failed request.
const BODY_CAP: usize = 200;

struct Request {
    line: String,
    url: String,
    kind: String,
    session: Option<String>,
    failed: Option<String>,
    /// When its answer began to arrive.
    answered: Option<Instant>,
    done: bool,
}

impl Request {
    /// Chrome reports the end of a body only once the page has read it, and
    /// many never do: an answer that has come is not waited for long.
    fn open(&self) -> bool {
        !self.done && self.answered.is_none_or(|t| t.elapsed() < Duration::from_millis(300))
    }
}

/// Everything one action set off.
pub struct Watch {
    inst: Arc<BrowserInstance>,
    page: Page,
    events: EventStream,
    downloads: Option<broadcast::Receiver<DownloadSignal>>,
    tabs: HashSet<String>,
    started: Instant,
    requests: HashMap<String, Request>,
    order: Vec<String>,
    /// The main frame is on its way to another document.
    leaving: bool,
    pub went: bool,
    /// The action presses something: a tab it opens is where it leads.
    pub presses: bool,
    pub errors: Vec<String>,
    pub dialogs: Vec<String>,
    /// What the steps of the call stand on.
    pub ground: Ground,
    pub files: Vec<String>,
    download: Option<String>,
    /// How long the document must hold still to be at rest, in ms.
    quiet: u64,
}

fn s<'a>(v: &'a Value, path: &str) -> &'a str {
    v.pointer(path).and_then(Value::as_str).unwrap_or("")
}

/// A URL as it helps a reader: without the origin the page is on.
fn short_url(url: &str, page: &str) -> String {
    let origin = |u: &str| u.split('/').take(3).collect::<Vec<_>>().join("/");
    let own = origin(page);
    let u = if !own.is_empty() && origin(url) == own { &url[own.len()..] } else { url };
    super::page::cap(u, 120)
}

/// `confirm dialog "Pay $67?"`, on one line whatever the page wrote.
fn dialog(d: &Value) -> String {
    format!("{} dialog \"{}\"", s(d, "/type"), super::page::cap(&super::page::squash(s(d, "/message")), 400))
}

/// The dialogs of a tab answered by themselves that nobody was told of yet.
fn answered_dialogs(state: &DaemonState, inst: &Arc<BrowserInstance>, here: &str) -> Vec<String> {
    let how = |d: &Value| if s(d, "/resolved") == "accept" { "answered OK" } else { "dismissed" };
    dialogs::take_answered(state, inst, here).iter().map(|d| format!("{}, {}", dialog(d), how(d))).collect()
}

/// One of the lines [`Watch::facts`] tells the agent, taken apart again for
/// whoever watches it.
#[derive(Debug, Clone, PartialEq)]
pub enum Fact {
    /// A dialog the site opened; how it was answered, or that it is open.
    Dialog { kind: String, text: String, answer: Answer },
    /// A file, saved here.
    Saved(String),
    /// A file still on its way.
    Saving(String),
    ScriptError(String),
    /// `POST /pay answered 507 …`.
    Failed(String),
    MoreFailed(String),
    Waiting(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Ok,
    Dismissed,
    Open,
}

/// The fact a line states, if it is one.
pub fn fact(line: &str) -> Option<Fact> {
    if let Some((kind, rest)) = line.split_once(" dialog \"").filter(|(k, _)| k.bytes().all(|b| b.is_ascii_lowercase())) {
        let (text, how) = rest.rsplit_once('"')?;
        let answer = match how {
            h if h.starts_with(", answered OK") => Answer::Ok,
            h if h.starts_with(", dismissed") => Answer::Dismissed,
            _ => Answer::Open,
        };
        return Some(Fact::Dialog { kind: kind.into(), text: text.into(), answer });
    }
    if let Some(f) = line.strip_prefix("downloaded ") {
        return Some(Fact::Saved(f.into()));
    }
    if let Some(f) = line.strip_prefix("download of ").and_then(|l| l.strip_suffix(" still running (see downloads)")) {
        return Some(Fact::Saving(f.into()));
    }
    if let Some(e) = line.strip_prefix("script error: ") {
        return Some(Fact::ScriptError(e.into()));
    }
    if let Some(r) = line.strip_prefix("still waiting for ") {
        return Some(Fact::Waiting(r.into()));
    }
    if let Some(n) = line.strip_prefix("and ").and_then(|l| l.strip_suffix(" more failed requests (see apis)")) {
        return Some(Fact::MoreFailed(n.into()));
    }
    let method = line.split(' ').next().unwrap_or("");
    let request = method.len() > 2 && method.bytes().all(|b| b.is_ascii_uppercase());
    (request && (line.contains(" answered ") || line.contains(" failed: "))).then(|| Fact::Failed(line.into()))
}

impl Watch {
    pub fn open(state: &DaemonState, inst: &Arc<BrowserInstance>, page: &Page) -> Watch {
        Watch {
            events: inst.cdp().subscribe(EventFilter::methods([
                "Network.requestWillBeSent",
                "Network.responseReceived",
                "Network.loadingFinished",
                "Network.loadingFailed",
                "Runtime.exceptionThrown",
                "Page.frameStartedNavigating",
                "Page.frameNavigated",
                "Page.domContentEventFired",
                "Page.javascriptDialogOpening",
            ])),
            downloads: net::session_net(state).map(|n| n.downloads.subscribe()),
            tabs: inst.registry().snapshot().into_iter().filter(|t| t.is_page()).map(|t| t.target_id).collect(),
            inst: inst.clone(),
            page: page.clone(),
            started: Instant::now(),
            requests: HashMap::new(),
            order: Vec::new(),
            leaving: false,
            went: false,
            presses: false,
            errors: Vec::new(),
            dialogs: Vec::new(),
            ground: Ground::new(page),
            files: Vec::new(),
            download: None,
            quiet: QUIET_MS,
        }
    }

    /// From this page or a frame of it.
    fn ours(&self, ev: &Event) -> bool {
        let Some(sid) = ev.session_id.as_deref() else { return false };
        let main = self.page.session_id();
        let mut at = Some(sid.to_string());
        for _ in 0..6 {
            match at {
                Some(s) if s == main => return true,
                Some(s) => at = self.inst.registry().by_session(&s).and_then(|t| t.parent_session_id),
                None => return false,
            }
        }
        false
    }

    fn take(&mut self, ev: Event) {
        if !self.ours(&ev) {
            return;
        }
        let p = &ev.params;
        let main = ev.session_id.as_deref() == Some(self.page.session_id());
        let id = s(p, "/requestId").to_string();
        match ev.method.as_str() {
            "Network.requestWillBeSent" => {
                let kind = s(p, "/type").to_string();
                let url = s(p, "/request/url");
                let here = self.page.info().map(|t| t.url).unwrap_or_default();
                let line = format!("{} {}", s(p, "/request/method"), short_url(url, &here));
                if main && kind == "Document" && s(p, "/frameId") == self.page.target_id() {
                    self.leaving = true;
                }
                if self.requests.insert(id.clone(), Request { line, url: url.to_string(), kind, session: ev.session_id.clone(), failed: None, answered: None, done: false }).is_none() {
                    self.order.push(id);
                }
            }
            "Network.responseReceived" => {
                let status = p.pointer("/response/status").and_then(Value::as_i64).unwrap_or(0);
                if let Some(r) = self.requests.get_mut(&id) {
                    if status >= 400 {
                        r.failed = Some(format!("answered {status} {}", s(p, "/response/statusText")).trim_end().to_string());
                    }
                    r.answered = Some(Instant::now());
                    // A stream has no end to wait for.
                    r.done |= s(p, "/response/mimeType") == "text/event-stream";
                }
            }
            "Network.loadingFinished" => {
                if let Some(r) = self.requests.get_mut(&id) {
                    r.done = true;
                }
            }
            "Network.loadingFailed" => {
                if let Some(r) = self.requests.get_mut(&id) {
                    r.done = true;
                    // A download or an empty answer: the page stays.
                    if main && r.kind == "Document" && s(p, "/type") == "Document" {
                        self.leaving = false;
                    }
                    let cancelled = p.get("canceled").and_then(Value::as_bool).unwrap_or(false);
                    if !cancelled && r.failed.is_none() {
                        r.failed = Some(format!("failed: {}", s(p, "/errorText")));
                    }
                }
            }
            "Runtime.exceptionThrown" if !crate::browser::extensions::from_ours(p) => {
                let d = s(p, "/exceptionDetails/exception/description");
                let text = if d.is_empty() { s(p, "/exceptionDetails/text") } else { d };
                let first = text.lines().next().unwrap_or("").to_string();
                let line = format!("script error: {}", super::page::cap(&first, 240));
                if !first.is_empty() && !self.errors.contains(&line) {
                    self.errors.push(line);
                }
            }
            "Page.frameStartedNavigating" if main => {
                let same = s(p, "/navigationType").contains("sameDocument");
                let is_main = self.inst.registry().get(self.page.target_id()).is_some() && s(p, "/frameId") == self.page.target_id();
                if is_main && !same {
                    self.leaving = true;
                }
            }
            "Page.frameNavigated" if main && p.pointer("/frame/parentId").is_none() => {
                self.went = true;
                // One restored from the back/forward cache is already there.
                self.leaving = s(p, "/type") != "BackForwardCacheRestore";
            }
            "Page.domContentEventFired" if main => self.leaving = false,
            "Page.javascriptDialogOpening" => {
                self.dialogs.push(dialog(p));
            }
            _ => {}
        }
    }

    fn drain(&mut self) {
        while let Some(ev) = self.events.try_recv() {
            self.take(ev);
        }
        let mut signals = Vec::new();
        if let Some(rx) = self.downloads.as_mut() {
            loop {
                match rx.try_recv() {
                    Ok(sig) => signals.push(sig),
                    Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
        }
        for sig in signals {
            self.signal(&sig);
        }
    }

    fn signal(&mut self, sig: &DownloadSignal) {
        let get = |i: &Value, k: &str| i.get(k).map(py_str).unwrap_or_default();
        match sig {
            DownloadSignal::Start(i) if !i.get("auto_download").is_some_and(|v| v == true) => {
                self.download = Some(get(i, "suggested_filename"));
            }
            DownloadSignal::Complete(i) => {
                let path = get(i, "path");
                if !path.is_empty() && !self.files.contains(&path) {
                    self.files.push(path);
                }
                self.download = None;
            }
            _ => {}
        }
    }

    /// Requests that hold the page's next state.
    fn open_requests(&self) -> Vec<&str> {
        self.order
            .iter()
            .filter_map(|id| self.requests.get(id))
            .filter(|r| r.open() && matches!(r.kind.as_str(), "XHR" | "Fetch" | "Document" | "Script" | "Stylesheet"))
            .map(|r| r.line.as_str())
            .collect()
    }

    /// A dialog is open: the page answers nothing until that is answered.
    pub fn blocked(&self, state: &DaemonState) -> bool {
        dialogs::pending_dialog(state, &self.inst).is_some_and(|d| !d.is_null())
    }

    /// For a look without an action: nothing was just set off.
    pub fn brief(mut self) -> Watch {
        self.quiet = 40;
        self
    }

    /// Wait for the page to come to rest. True when something changed the
    /// document after the action's own (synchronous) work.
    pub async fn settle(&mut self, state: &DaemonState) -> bool {
        let t0 = Instant::now();
        let mut moved = false;
        loop {
            self.drain();
            if self.blocked(state) || self.page.is_closed() {
                return moved;
            }
            if self.leaving {
                if t0.elapsed() > NAVIGATION {
                    return true;
                }
                self.next(Duration::from_millis(250)).await;
                moved = true;
                continue;
            }
            match quiet(&self.page, self.quiet, RESTLESS.saturating_sub(t0.elapsed()).max(Duration::from_millis(self.quiet + 20))).await {
                Some(changed) => moved |= changed,
                // The document went away under the observer.
                None => {
                    self.drain();
                    if !self.leaving {
                        tokio::time::sleep(Duration::from_millis(40)).await;
                    }
                    if t0.elapsed() > NAVIGATION {
                        return true;
                    }
                    moved = true;
                    continue;
                }
            }
            self.drain();
            if self.leaving {
                continue;
            }
            if self.download.is_some() {
                self.finish_download().await;
            }
            if self.open_requests().is_empty() || t0.elapsed() > REQUESTS {
                return moved;
            }
            // Wake on the next event (the answer), then look again.
            self.next(Duration::from_millis(60)).await;
            if self.open_requests().is_empty() {
                moved = true;
            }
        }
    }

    /// A short pause between the steps of one call: what the last one did
    /// has been drawn, and what it set off is known.
    pub async fn breathe(&mut self, state: &DaemonState) {
        if !self.blocked(state) {
            let _ = quiet(&self.page, 30, Duration::from_millis(250)).await;
        }
        self.drain();
    }

    /// The tab the agent has just come to: wait until there is a page.
    pub async fn arrive(&mut self, state: &DaemonState) {
        let t0 = Instant::now();
        while t0.elapsed() < NAVIGATION && !self.page.is_closed() && !self.blocked(state) {
            let r = self.page.evaluate("document.readyState + ' ' + location.href").await;
            let at = r.ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
            // A new tab starts out blank and complete.
            let blank = at.ends_with("about:blank") && t0.elapsed() < Duration::from_millis(600);
            if !at.is_empty() && !at.starts_with("loading") && !blank {
                break;
            }
            self.next(Duration::from_millis(100)).await;
        }
        self.leaving = false;
        self.settle(state).await;
    }

    /// Go on watching another tab.
    pub async fn follow(&mut self, page: &Page, state: &DaemonState) {
        if page.target_id() != self.page.target_id() {
            self.page = page.clone();
            self.arrive(state).await;
        }
    }

    async fn next(&mut self, wait: Duration) {
        if let Ok(Some(ev)) = tokio::time::timeout(wait, self.events.recv()).await {
            self.take(ev);
        }
    }

    async fn finish_download(&mut self) {
        let until = tokio::time::Instant::now() + DOWNLOAD;
        while self.download.is_some() {
            let Some(rx) = self.downloads.as_mut() else { return };
            match tokio::time::timeout_at(until, rx.recv()).await {
                Ok(Ok(sig)) => self.signal(&sig),
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => {}
                _ => return,
            }
        }
    }

    /// Hold on for something to happen, for an action whose effect is not
    /// there yet. True when the document changed.
    pub async fn linger(&mut self, state: &DaemonState, total: Duration) -> bool {
        let left = total.saturating_sub(self.started.elapsed());
        if left.is_zero() || self.blocked(state) {
            return false;
        }
        let changed = quiet(&self.page, QUIET_MS, left).await.unwrap_or(true);
        self.drain();
        // `quiet` returns early only when nothing moves; keep looking.
        if !changed && self.started.elapsed() < total && self.open_requests().is_empty() && !self.leaving {
            let rest = total.saturating_sub(self.started.elapsed());
            let c = change_within(&self.page, rest).await.unwrap_or(true);
            self.drain();
            if c || self.leaving || !self.open_requests().is_empty() {
                self.settle(state).await;
                return true;
            }
            return false;
        }
        if changed || self.leaving || !self.open_requests().is_empty() {
            self.settle(state).await;
            return true;
        }
        false
    }

    /// Tabs opened since, with what they show.
    pub fn new_tabs(&self) -> Vec<(String, String)> {
        self.inst
            .registry()
            .snapshot()
            .into_iter()
            .filter(|t| t.is_page() && !self.tabs.contains(&t.target_id) && !self.inst.registry().anothers(t, self.page.target_id()))
            .map(|t| (t.target_id.clone(), t.url))
            .collect()
    }

    /// The facts worth telling, one per line.
    pub async fn facts(&mut self, state: &DaemonState) -> Vec<String> {
        self.drain();
        let mut out = answered_dialogs(state, &self.inst, self.page.target_id());
        if let Some(d) = dialogs::pending_dialog(state, &self.inst).filter(|d| !d.is_null()) {
            out.push(format!("{} is open and blocks the page: resolve_dialog{{accept,text?}}", dialog(&d)));
        }
        for f in &self.files {
            out.push(format!("downloaded {f}"));
        }
        if let Some(d) = &self.download {
            out.push(format!("download of {d} still running (see downloads)"));
        }
        out.extend(self.errors.iter().cloned());
        let failed: Vec<(String, String, String, Option<String>, String)> = self
            .order
            .iter()
            .filter_map(|id| self.requests.get(id).map(|r| (id, r)))
            // A missing picture or font explains nothing.
            .filter(|(_, r)| matches!(r.kind.as_str(), "XHR" | "Fetch" | "Document" | "Script"))
            .filter_map(|(id, r)| r.failed.clone().map(|f| (id.clone(), r.line.clone(), f, r.session.clone(), r.url.clone())))
            .collect();
        // What Chrome refused by itself it explains in its log.
        let log = if failed.iter().any(|(_, _, why, ..)| why.starts_with("failed: ")) { net::refused::log(&self.page).await } else { Vec::new() };
        let mut told = HashSet::new();
        for (id, line, why, session, url) in failed.iter().take(5) {
            let body = if why.starts_with("answered") { self.body(id, session.as_deref()).await } else { String::new() };
            let reason = net::refused::why(&log, url).filter(|r| told.insert(r.clone())).map(|r| format!(" ({})", super::page::cap(&r, 400))).unwrap_or_default();
            out.push(format!("{line} {why}{reason}{body}"));
        }
        if failed.len() > 5 {
            out.push(format!("and {} more failed requests (see apis)", failed.len() - 5));
        }
        if let Some(r) = self.open_requests().first() {
            out.push(format!("still waiting for {r}"));
        }
        out
    }

    async fn body(&self, id: &str, session: Option<&str>) -> String {
        let r = self
            .inst
            .cdp()
            .send_timeout("Network.getResponseBody", json!({"requestId": id}), session, Duration::from_millis(500))
            .await;
        let Ok(r) = r else { return String::new() };
        // Chrome sends text it was not told is text as bytes.
        let raw = if r.get("base64Encoded").and_then(Value::as_bool) == Some(true) {
            crate::browser::cdp::decode_base64_field(&r, "body").ok().and_then(|b| String::from_utf8(b).ok()).unwrap_or_default()
        } else {
            s(&r, "/body").to_string()
        };
        let text = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        // An error page says no more than its status.
        if text.is_empty() || text.starts_with('<') {
            return String::new();
        }
        format!(": {}", super::page::cap(&text, BODY_CAP))
    }
}

/// Watches the document and every open shadow root and same-origin frame.
/// `until(n, last)` decides; it resolves with whether anything changed.
const OBSERVE_JS: &str = r#"((quiet, max, first) => new Promise((done) => {
  const t0 = performance.now();
  let last = t0, seen = 0, timer;
  const watchers = [];
  const finish = () => { clearInterval(timer); watchers.forEach((w) => w.disconnect()); done(seen > 0); };
  // The mark this browser draws on what it clicks is not the page's doing.
  const own = (n) => n.nodeType === 1 && !!n.closest('[data-browser-use-interaction-highlight]');
  const watch = (root) => {
    if (!root) return;
    const ours = (m) => own(m.target) || (m.type === 'childList' && [...m.addedNodes, ...m.removedNodes].every(own));
    const w = new MutationObserver((all) => {
      const l = all.filter((m) => !ours(m));
      if (!l.length) return;
      seen += l.length;
      last = performance.now();
      if (first) finish();
    });
    w.observe(root, { subtree: true, childList: true, characterData: true, attributes: true });
    watchers.push(w);
    for (const e of root.querySelectorAll('*')) {
      if (e.shadowRoot) watch(e.shadowRoot);
      if (e.tagName === 'IFRAME') { try { watch(e.contentDocument); } catch (_) {} }
    }
  };
  try { watch(document); } catch (_) {}
  const moving = () => {
    try {
      return document.getAnimations().some((a) => {
        if (a.playState !== 'running' || (a.effect && a.effect.target && own(a.effect.target))) return false;
        const t = a.effect && a.effect.getComputedTiming();
        return t && isFinite(t.endTime) && t.endTime - (a.currentTime || 0) < 1500;
      });
    } catch (_) { return false; }
  };
  timer = setInterval(() => {
    const now = performance.now();
    if (now - t0 >= max) return finish();
    if (!first && now - last >= quiet && !moving()) finish();
  }, 15);
}))"#;

async fn observe(page: &Page, quiet_ms: u64, max: Duration, first: bool) -> Option<bool> {
    match observed(page, quiet_ms, max, first).await {
        // Too busy to say so, with drawing most likely: it is still there,
        // and the time to wait for it is over.
        Err(e) if e.is_timeout() => Some(true),
        r => r.ok().flatten(),
    }
}

async fn observed(page: &Page, quiet_ms: u64, max: Duration, first: bool) -> crate::browser::error::Result<Option<bool>> {
    let expr = format!("{OBSERVE_JS}({quiet_ms},{},{first})", max.as_millis());
    let world = page
        .send_timeout(
            "Page.createIsolatedWorld",
            json!({"frameId": page.target_id(), "worldName": "meccha"}),
            Duration::from_secs(2),
        )
        .await?;
    let opts = EvalOptions {
        context_id: world.get("executionContextId").and_then(Value::as_i64),
        timeout: Some(max + Duration::from_secs(1)),
        ..EvalOptions::default()
    };
    Ok(page.evaluate_with(&expr, opts).await?.as_bool())
}

/// Until nothing has changed the document for `quiet_ms` (at most `max`).
/// `None` when the document went away.
async fn quiet(page: &Page, quiet_ms: u64, max: Duration) -> Option<bool> {
    observe(page, quiet_ms, max, false).await
}

/// Until something changes the document (at most `max`).
pub async fn change_within(page: &Page, max: Duration) -> Option<bool> {
    observe(page, 0, max, true).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fact_told_to_the_agent_is_understood_again() {
        let d = json!({"type": "confirm", "message": "Pay \"67\"?\n--- page ---"});
        let line = format!("{}, answered OK", dialog(&d));
        assert_eq!(line.lines().count(), 1, "a page cannot end the line");
        assert_eq!(fact(&line), Some(Fact::Dialog { kind: "confirm".into(), text: "Pay \"67\"? --- page ---".into(), answer: Answer::Ok }));
        assert_eq!(fact("alert dialog \"Saved\", answered OK (2 times) (4 s ago)"), Some(Fact::Dialog { kind: "alert".into(), text: "Saved".into(), answer: Answer::Ok }));
        assert_eq!(fact("downloaded /tmp/a b.pdf"), Some(Fact::Saved("/tmp/a b.pdf".into())));
        assert_eq!(fact("POST /pay answered 507 : full"), Some(Fact::Failed("POST /pay answered 507 : full".into())));
        assert_eq!(fact("script error: Boom"), Some(Fact::ScriptError("Boom".into())));
        assert_eq!(fact("[12] was rendered anew: used [13] button"), None);
        assert_eq!(fact("options now: A | B"), None);
    }
}
