//! Citation check: a cited URL must have been fetched successfully in this
//! session (by any tool: WebFetch, the Browser, or a shell command such as
//! `curl`) and a quoted passage must appear in what was fetched from that
//! URL. Costs no model calls. Used three ways:
//!
//! - on every final answer of every agent (main and subagents): problems go
//!   back to the model once, before the turn ends, so it can correct the
//!   answer, and the main answer gets a compact `Citation check:` footer;
//! - on every report a subagent returns (the parent sees the footer), and
//! - on demand through `WebFetch` with `quote`.
//!
//! The record of what was fetched is per agent tree (the root session and
//! its subagents): every fetch attempt with how it was made and its status,
//! WebFetch's page text in the research cache, shell fetches' output and what
//! stood on the browser's pages here.

use super::cache::{load_page, PageEntry};
use super::shell_fetch::{self, ShellFetch};
use super::{normalize_url, session_root};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// Fetch attempts kept per agent tree (oldest fall off).
const ATTEMPT_CAP: usize = 400;
/// Characters of a shell fetch's output kept for quote checks.
const SHELL_TEXT_CAP: usize = 200_000;

/// One fetch of a URL, by any tool.
#[derive(Debug, Clone)]
struct Attempt {
    url: String,
    via: String,
    status: Option<u16>,
    ok: bool,
    /// Output of a shell fetch, or what stood on a page of the browser
    /// (WebFetch's text is in the page cache).
    text: Option<Arc<str>>,
}

#[derive(Default)]
struct Registry {
    /// root session → normalized URL → normalized URL its page is cached under.
    fetched: HashMap<String, HashMap<String, String>>,
    /// root session → URLs returned by searches.
    seen: HashMap<String, HashSet<String>>,
    /// root session → every fetch attempt, oldest first.
    attempts: HashMap<String, Vec<Attempt>>,
}

fn registry() -> &'static Mutex<Registry> {
    static REG: OnceLock<Mutex<Registry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(Registry::default()))
}

fn push_attempt(reg: &mut Registry, root: &str, attempt: Attempt) {
    let list = reg.attempts.entry(root.to_string()).or_default();
    list.push(attempt);
    if list.len() > ATTEMPT_CAP {
        let extra = list.len() - ATTEMPT_CAP;
        list.drain(..extra);
    }
}

/// Record that WebFetch read `url` (and the URL it ended at) in this
/// session; its text is cached under `cache_url`.
pub fn record_fetch(session_id: &str, url: &str, final_url: &str, cache_url: &str) {
    let mut reg = registry().lock().unwrap_or_else(|p| p.into_inner());
    let root = session_root(session_id).to_string();
    let map = reg.fetched.entry(root.clone()).or_default();
    let cache = normalize_url(cache_url);
    map.insert(normalize_url(url), cache.clone());
    map.insert(normalize_url(final_url), cache);
    push_attempt(&mut reg, &root, Attempt { url: normalize_url(url), via: "WebFetch".into(), status: None, ok: true, text: None });
}

/// Record a fetch that failed (`status` when the server answered).
pub fn record_failure(session_id: &str, url: &str, status: Option<u16>, via: &str) {
    let mut reg = registry().lock().unwrap_or_else(|p| p.into_inner());
    let root = session_root(session_id).to_string();
    push_attempt(&mut reg, &root, Attempt { url: normalize_url(url), via: via.to_string(), status, ok: false, text: None });
}

/// Record what a shell command fetched and the output it showed.
pub fn record_shell(session_id: &str, fetches: &[ShellFetch], output: &str) {
    if fetches.is_empty() {
        return;
    }
    let text: Arc<str> = Arc::from(output.chars().take(SHELL_TEXT_CAP).collect::<String>());
    let mut reg = registry().lock().unwrap_or_else(|p| p.into_inner());
    let root = session_root(session_id).to_string();
    for f in fetches {
        push_attempt(
            &mut reg,
            &root,
            Attempt {
                url: normalize_url(&f.url),
                via: f.via.clone(),
                status: f.status,
                ok: f.ok,
                text: f.ok.then(|| text.clone()),
            },
        );
    }
}

/// How a page of the browser is named in the record.
const BROWSER: &str = "Browser";

/// Record a page the browser showed: its address, the status it was answered
/// with (0: it never loaded; `None`: as known before), and what stood on it.
/// A page that changes while it is open stays one page: what stood on it
/// earlier can still be quoted.
pub fn record_page(session_id: &str, url: &str, status: Option<u16>, text: &str) {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return;
    }
    let url = normalize_url(url);
    let mut reg = registry().lock().unwrap_or_else(|p| p.into_inner());
    let root = session_root(session_id).to_string();
    let list = reg.attempts.entry(root.clone()).or_default();
    let last = list.iter().rev().find(|a| a.via == BROWSER && a.url == url);
    let status = status.or_else(|| last.and_then(|a| a.status.or((!a.ok).then_some(0))));
    let ok = status.is_none_or(|s| (1..400).contains(&s));
    let before = list.iter().position(|a| a.via == BROWSER && a.url == url && a.ok == ok).map(|at| list.remove(at));
    let known = before.and_then(|a| a.text);
    let text = match known {
        Some(known) if known.contains(text) => known,
        known => {
            let all = format!("{}\n{text}", known.as_deref().unwrap_or_default());
            let over = all.chars().count().saturating_sub(SHELL_TEXT_CAP);
            Arc::from(all.chars().skip(over).collect::<String>())
        }
    };
    push_attempt(&mut reg, &root, Attempt { url, via: BROWSER.into(), status: status.filter(|s| *s > 0), ok, text: ok.then_some(text) });
}

/// Record what a finished shell command fetched, if it fetched anything.
/// For a lone URL that failed, returns a note naming a similar link a page
/// fetched earlier this session contains (generic path similarity).
pub fn record_shell_command(session_id: &str, command: &str, stdout: &str, stderr: &str, exit_code: Option<i32>, cache_root: &Path) -> Option<String> {
    let fetches = shell_fetch::analyze(command, stdout, stderr, exit_code);
    if fetches.is_empty() {
        return None;
    }
    let shown = if stderr.trim().is_empty() { stdout.to_string() } else { format!("{stdout}\n{stderr}") };
    record_shell(session_id, &fetches, &shown);
    match fetches.as_slice() {
        [only] if !only.ok && only.status.is_some_and(|s| s == 404 || s == 410) => {
            let close = FetchView::for_session(session_id, cache_root).close_link(&only.url)?;
            Some(format!("[HTTP {} for {}. A page fetched earlier this session links to {close}]", only.status.unwrap_or(404), only.url))
        }
        _ => None,
    }
}

/// Record URLs a search returned (cited but never fetched is worth naming).
pub fn record_seen<'a>(session_id: &str, urls: impl IntoIterator<Item = &'a str>) {
    let mut reg = registry().lock().unwrap_or_else(|p| p.into_inner());
    let set = reg.seen.entry(session_root(session_id).to_string()).or_default();
    set.extend(urls.into_iter().map(normalize_url));
}

/// The cached page for a URL WebFetch read in this session.
pub fn fetched_page(session_id: &str, url: &str, cache_root: &Path) -> Option<PageEntry> {
    let root = session_root(session_id).to_string();
    let key = normalize_url(url);
    let cache_url = {
        let reg = registry().lock().unwrap_or_else(|p| p.into_inner());
        reg.fetched.get(&root).and_then(|m| m.get(&key).cloned())
    };
    match cache_url {
        Some(cache_url) => load_page(cache_root, &cache_url),
        // Fetched by this session in an earlier process (a resumed session).
        None => load_page(cache_root, url).filter(|e| !e.session.is_empty() && e.session == root),
    }
}

/// The letters and digits alone, in lower case: markup, punctuation, quote
/// styles, line breaks and where a word was split don't decide a match, nor
/// do the addresses of links.
fn normalize_for_match(text: &str) -> String {
    static LINK: OnceLock<Regex> = OnceLock::new();
    let link = LINK.get_or_init(|| Regex::new(r#"\]\((?:[^()\s]|\([^()\s]*\))*(?:\s+"[^"\n]*")?\s*\)"#).unwrap());
    link.replace_all(text, "]").chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn quote_parts(quote: &str) -> Vec<String> {
    quote
        .split("[...]")
        .flat_map(|p| p.split("..."))
        .flat_map(|p| p.split('…'))
        .map(normalize_for_match)
        .filter(|p| !p.is_empty())
        .collect()
}

fn parts_in(parts: &[String], haystack: &str) -> bool {
    if parts.is_empty() {
        return false;
    }
    let mut from = 0usize;
    for part in parts {
        match haystack[from..].find(part.as_str()) {
            Some(pos) => from += pos + part.len(),
            None => return false,
        }
    }
    true
}

/// Whether `quote` appears in `text`. An ellipsis splits the quote into
/// parts that must appear in order.
pub fn quote_in_text(quote: &str, text: &str) -> bool {
    parts_in(&quote_parts(quote), &normalize_for_match(text))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Citation {
    pub urls: Vec<String>,
    pub quote: Option<String>,
    /// Its line, where an answer may say itself how the address answered.
    pub line: String,
}

fn url_re() -> &'static Regex {
    static URL: OnceLock<Regex> = OnceLock::new();
    URL.get_or_init(|| Regex::new(r#"https?://[^\s<>"'`\)\]]+"#).unwrap())
}

fn clean_url(raw: &str) -> String {
    raw.trim_end_matches(['.', ',', ';', ':', '!', '?', '*', '_']).to_string()
}

/// Citations in a report: every URL, and every quoted passage (12+ chars in
/// straight or curly double quotes) paired with the URLs on its line.
pub fn extract_citations(report: &str) -> Vec<Citation> {
    static QUOTE: OnceLock<Regex> = OnceLock::new();
    if !report.contains("http") {
        return Vec::new();
    }
    let quote_re = QUOTE.get_or_init(|| Regex::new(r#""([^"\n]{12,600})"|“([^”\n]{12,600})”"#).unwrap());
    let mut out: Vec<Citation> = Vec::new();
    let mut url_only: HashSet<String> = HashSet::new();
    for line in report.lines() {
        let urls: Vec<String> = url_re().find_iter(line).map(|m| clean_url(m.as_str())).collect();
        if urls.is_empty() {
            continue;
        }
        let quotes: Vec<String> = quote_re
            .captures_iter(line)
            .filter_map(|c| c.get(1).or_else(|| c.get(2)).map(|m| m.as_str().trim().to_string()))
            .filter(|q| !q.starts_with("http"))
            .collect();
        if quotes.is_empty() {
            for url in urls {
                if url_only.insert(normalize_url(&url)) {
                    out.push(Citation { urls: vec![url], quote: None, line: line.to_string() });
                }
            }
        } else {
            for quote in quotes {
                out.push(Citation { urls: urls.clone(), quote: Some(quote), line: line.to_string() });
            }
        }
    }
    out
}

/// Text outside fenced code blocks (a URL in example code is not a citation).
fn prose_only(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut fenced = false;
    for line in text.lines() {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if !fenced {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Loopback, private-network and reserved example hosts: URLs that name
/// the user's own services or placeholders rather than sources.
fn local_or_placeholder_host(host: &str) -> bool {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    h == "localhost"
        || h.ends_with(".localhost")
        || h.ends_with(".local")
        || h.ends_with(".internal")
        || h.starts_with("127.")
        || h.starts_with("10.")
        || h.starts_with("192.168.")
        || h == "0.0.0.0"
        || h == "::1"
        || ["example.com", "example.org", "example.net"].iter().any(|e| h == *e || h.ends_with(&format!(".{e}")))
        || [".example", ".test", ".invalid"].iter().any(|t| h.ends_with(t))
}

/// One document fetched this session.
#[derive(Debug, Clone)]
pub struct Doc {
    /// Normalized URL.
    pub url: String,
    pub via: String,
    /// Readable text, for quote checks.
    pub text: Arc<str>,
    /// Text as fetched (markup kept), for links.
    pub raw: Arc<str>,
}

/// Everything this agent tree fetched or saw, for checking citations.
#[derive(Debug, Default)]
pub struct FetchView {
    pub docs: Vec<Doc>,
    /// Failed fetches: normalized URL, status, how.
    pub failures: Vec<(String, Option<u16>, String)>,
    /// URLs search results (or the conversation) showed.
    pub seen: HashSet<String>,
    root: String,
    cache_root: Option<PathBuf>,
}

/// All that WebFetch showed of a page, its title included.
fn page_text(entry: &PageEntry) -> String {
    [entry.title.as_deref(), Some(entry.text.as_str()), entry.full_text.as_deref()].into_iter().flatten().collect::<Vec<_>>().join("\n\n")
}

impl FetchView {
    /// The view of this session's agent tree.
    pub fn for_session(session_id: &str, cache_root: &Path) -> FetchView {
        let root = session_root(session_id).to_string();
        let (fetched, seen, attempts) = {
            let reg = registry().lock().unwrap_or_else(|p| p.into_inner());
            (
                reg.fetched.get(&root).cloned().unwrap_or_default(),
                reg.seen.get(&root).cloned().unwrap_or_default(),
                reg.attempts.get(&root).cloned().unwrap_or_default(),
            )
        };
        let mut view = FetchView { seen, root, cache_root: Some(cache_root.to_path_buf()), ..Default::default() };
        let mut pages: HashMap<String, Option<Arc<str>>> = HashMap::new();
        let mut keys: Vec<(&String, &String)> = fetched.iter().collect();
        keys.sort();
        for (url, cache_url) in keys {
            let text = pages
                .entry(cache_url.clone())
                .or_insert_with(|| load_page(cache_root, cache_url).map(|e| Arc::from(page_text(&e))))
                .clone();
            if let Some(text) = text {
                view.docs.push(Doc { url: url.clone(), via: "WebFetch".into(), text: text.clone(), raw: text });
            }
        }
        for a in attempts {
            match (a.ok, a.text) {
                (true, Some(raw)) => {
                    // What stood on a page is no markup, whatever it says.
                    let text = if a.via == BROWSER { raw.clone() } else { Arc::from(shell_fetch::readable_text(&raw)) };
                    view.docs.push(Doc { url: a.url, via: a.via, text, raw });
                }
                (true, None) => {}
                (false, _) => view.failures.push((a.url, a.status, a.via)),
            }
        }
        view
    }

    /// Add a document (tests, and callers with text of their own).
    pub fn add_doc(&mut self, url: &str, via: &str, raw: &str) {
        let raw: Arc<str> = Arc::from(raw);
        let text: Arc<str> = Arc::from(shell_fetch::readable_text(&raw));
        self.docs.push(Doc { url: normalize_url(url), via: via.to_string(), text, raw });
    }

    pub fn add_failure(&mut self, url: &str, status: Option<u16>, via: &str) {
        self.failures.push((normalize_url(url), status, via.to_string()));
    }

    /// Nothing fetched, failed or searched in this tree.
    pub fn is_empty(&self) -> bool {
        self.docs.is_empty() && self.failures.is_empty() && self.seen.is_empty()
    }

    fn texts_for(&self, url: &str) -> Vec<Arc<str>> {
        let key = normalize_url(url);
        let mut out: Vec<Arc<str>> = self.docs.iter().filter(|d| d.url == key).map(|d| d.text.clone()).collect();
        if out.is_empty() {
            if let Some(root) = &self.cache_root {
                if let Some(entry) = load_page(root, url).filter(|e| !e.session.is_empty() && e.session == self.root) {
                    out.push(Arc::from(page_text(&entry)));
                }
            }
        }
        out
    }

    fn failure_for(&self, url: &str) -> Option<(Option<u16>, String)> {
        let key = normalize_url(url);
        self.failures.iter().rev().find(|(u, _, _)| *u == key).map(|(_, s, v)| (*s, v.clone()))
    }

    /// Whether the answer says itself with which error the address answered:
    /// then that is what it reports, and it is so.
    fn error_named(&self, c: &Citation) -> bool {
        let line = url_re().replace_all(&c.line, " ");
        let named = |status: u16| line.split(|c: char| !c.is_alphanumeric()).any(|w| w == status.to_string());
        let urls: Vec<String> = c.urls.iter().map(|u| normalize_url(u)).collect();
        self.failures.iter().any(|(u, status, _)| urls.contains(u) && status.is_some_and(named))
    }

    /// Whether a local address is one this session drew on: it opened that
    /// page, or asked its host by command. Having looked at one page of what
    /// it builds makes no source of the others.
    fn drew_on(&self, url: &str) -> bool {
        let (host, key) = (super::host_of(url), normalize_url(url));
        let same = |u: &str, via: &str| if via == BROWSER { *u == key } else { super::host_of(u) == host };
        self.docs.iter().any(|d| same(&d.url, &d.via)) || self.failures.iter().any(|(u, _, via)| same(u, via))
    }

    /// A fetched document (other than `except`) that contains `quote`.
    fn found_in(&self, quote: &str, except: &[String]) -> Option<String> {
        let parts = quote_parts(quote);
        let except: HashSet<String> = except.iter().map(|u| normalize_url(u)).collect();
        self.docs
            .iter()
            .rev()
            .filter(|d| !except.contains(&d.url))
            .find(|d| parts_in(&parts, &normalize_for_match(&d.text)))
            .map(|d| d.url.clone())
    }

    /// The best link to a page like `url` in what this session fetched: the
    /// same site, sharing nearly all of the path's distinctive words and
    /// numbers (`/2026-11-12/Rust-1.100.0/` vs `/2026/11/12/Rust-1.100.0/`).
    pub fn close_link(&self, url: &str) -> Option<String> {
        let target = reqwest::Url::parse(url).ok()?;
        let host = target.host_str()?.trim_start_matches("www.").to_ascii_lowercase();
        let wanted = path_tokens(target.path());
        if wanted.len() < 2 {
            return None;
        }
        let key = normalize_url(url);
        let mut best: Option<(f64, String)> = None;
        let mut considered: HashSet<String> = HashSet::new();
        for doc in &self.docs {
            for link in links_in(&doc.raw, &doc.url) {
                let Ok(parsed) = reqwest::Url::parse(&link) else { continue };
                let link_host = parsed.host_str().unwrap_or("").trim_start_matches("www.").to_ascii_lowercase();
                if link_host != host || normalize_url(&link) == key || !considered.insert(link.clone()) {
                    continue;
                }
                let tokens = path_tokens(parsed.path());
                let shared = shared_count(&wanted, &tokens);
                let score = 2.0 * shared as f64 / (wanted.len() + tokens.len()) as f64;
                if shared >= 2 && score >= 0.8 {
                    let better = match &best {
                        None => true,
                        Some((s, l)) => score > *s + 1e-9 || ((score - *s).abs() < 1e-9 && link.len() < l.len()),
                    };
                    if better {
                        best = Some((score, link));
                    }
                }
            }
        }
        best.map(|(_, link)| link)
    }
}

/// The links on `pages` (URL, HTML) to pages of the same site whose paths
/// share the most words with `url`'s, best first. For a URL that does not
/// exist: real addresses instead of another guess.
pub fn similar_links(url: &str, pages: &[(String, String)], max: usize) -> Vec<String> {
    let Ok(target) = reqwest::Url::parse(url) else { return Vec::new() };
    let site = |u: &reqwest::Url| u.host_str().unwrap_or("").trim_start_matches("www.").to_ascii_lowercase();
    let words = |u: &reqwest::Url| {
        let mut words: Vec<String> = path_tokens(u.path()).into_iter().filter(|t| !matches!(t.as_str(), "html" | "htm" | "php" | "aspx" | "index")).collect();
        words.sort();
        words.dedup();
        words
    };
    let wanted = words(&target);
    // Words of the missing page's own name say more than its folders'.
    let name = target.path_segments().and_then(|s| s.filter(|p| !p.is_empty()).last().map(path_tokens)).unwrap_or_default();
    let own = target.path().rsplit('/').next().unwrap_or("");
    let mut seen: HashSet<String> = HashSet::from([normalize_url(url)]);
    let mut out: Vec<(f64, String)> = Vec::new();
    for (base, html) in pages {
        for link in links_in(html, base) {
            let Ok(parsed) = reqwest::Url::parse(&link) else { continue };
            let asset = parsed.path().rsplit_once('.').map(|(_, ext)| matches!(ext, "css" | "js" | "png" | "svg" | "ico" | "jpg" | "jpeg" | "gif" | "webp" | "woff2" | "woff" | "json" | "xml")).unwrap_or(false);
            if asset || link.len() > 300 || site(&parsed) != site(&target) || !seen.insert(normalize_url(&link)) {
                continue;
            }
            // What a wiki says about the missing page itself: its history, its talk.
            let about_it = parsed.path().rsplit_once('/').is_some_and(|(before, last)| !own.is_empty() && last == own && before.split('/').any(|p| p.contains(':') && !p.starts_with("http")));
            if about_it {
                continue;
            }
            let has = words(&parsed);
            let named = name.iter().filter(|w| w.chars().count() > 2 && has.contains(w)).count();
            if named == 0 {
                continue;
            }
            let shared = wanted.iter().filter(|w| has.contains(w)).count();
            out.push((2.0 * (shared + named) as f64 / (wanted.len() + name.len() + has.len()) as f64, normalize_url(&link)));
        }
    }
    out.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.len().cmp(&b.1.len())).then_with(|| a.1.cmp(&b.1)));
    out.into_iter().take(max).map(|(_, link)| link).collect()
}

/// Lowercase words and numbers of a URL path.
fn path_tokens(path: &str) -> Vec<String> {
    path.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).map(str::to_lowercase).collect()
}

fn shared_count(a: &[String], b: &[String]) -> usize {
    let mut rest: Vec<&String> = b.iter().collect();
    let mut shared = 0;
    for t in a {
        if let Some(i) = rest.iter().position(|r| *r == t) {
            rest.swap_remove(i);
            shared += 1;
        }
    }
    shared
}

/// Absolute links in fetched text: bare URLs, and `href`/`src` attributes
/// resolved against the page's URL.
fn links_in(raw: &str, base: &str) -> Vec<String> {
    static HREF: OnceLock<Regex> = OnceLock::new();
    let href = HREF.get_or_init(|| Regex::new(r#"(?i)(?:href|src)\s*=\s*["']([^"'#\s]+)"#).unwrap());
    let mut out: Vec<String> = url_re().find_iter(raw).map(|m| clean_url(m.as_str())).collect();
    if let Ok(base) = reqwest::Url::parse(base) {
        for c in href.captures_iter(raw) {
            let link = shell_fetch::readable_text(&c[1]);
            if let Ok(abs) = base.join(link.trim()) {
                out.push(abs.to_string());
            }
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// The quote is in a page fetched from the cited URL.
    Verified,
    /// The URL was fetched; there is no quote to check. Or it answered with
    /// the error the answer reports.
    Fetched,
    /// Never fetched this session; `seen` when a search or the conversation
    /// showed it. `found_in`: a fetched page that has the quote. `close`: a
    /// fetched page links to a similar URL.
    NotFetched { seen: bool, found_in: Option<String>, close: Option<String> },
    /// Every fetch of the URL failed.
    FetchFailed { status: Option<u16>, via: String, found_in: Option<String>, close: Option<String> },
    /// Fetched, but the quote isn't in what came back (`found_in`: it is in
    /// another fetched page).
    QuoteNotFound { found_in: Option<String> },
}

impl Verdict {
    /// A problem worth sending back to the model: anything but a fetched
    /// citation, and an unfetched URL only when nothing showed it (a URL
    /// from search results or a tool's output is not invented).
    fn needs_correction(&self, has_quote: bool) -> bool {
        match self {
            Verdict::Verified | Verdict::Fetched => false,
            Verdict::NotFetched { seen, .. } => has_quote || !seen,
            Verdict::FetchFailed { .. } | Verdict::QuoteNotFound { .. } => true,
        }
    }
}

/// Check citations against what this session fetched.
pub fn check(citations: &[Citation], view: &FetchView) -> Vec<(Citation, Verdict)> {
    citations
        .iter()
        .map(|c| {
            let texts: Vec<Arc<str>> = c.urls.iter().flat_map(|u| view.texts_for(u)).collect();
            let found_in = || c.quote.as_deref().and_then(|q| view.found_in(q, &c.urls));
            let url = c.urls.first().map(String::as_str).unwrap_or("");
            let verdict = if !texts.is_empty() {
                match &c.quote {
                    None => Verdict::Fetched,
                    Some(q) if texts.iter().any(|t| quote_in_text(q, t)) => Verdict::Verified,
                    Some(_) if view.error_named(c) => Verdict::Fetched,
                    Some(_) => Verdict::QuoteNotFound { found_in: found_in() },
                }
            } else if view.error_named(c) {
                Verdict::Fetched
            } else if let Some((status, via)) = c.urls.iter().find_map(|u| view.failure_for(u)) {
                Verdict::FetchFailed { status, via, found_in: found_in(), close: view.close_link(url) }
            } else {
                Verdict::NotFetched {
                    seen: c.urls.iter().any(|u| view.seen.contains(&normalize_url(u))),
                    found_in: found_in(),
                    close: view.close_link(url),
                }
            };
            (c.clone(), verdict)
        })
        .collect()
}

/// Check a subagent report against this session's fetches.
pub fn check_report(report: &str, session_id: &str, cache_root: &Path) -> Vec<(Citation, Verdict)> {
    let citations = extract_citations(&prose_only(report));
    if citations.is_empty() {
        return Vec::new();
    }
    let view = FetchView::for_session(session_id, cache_root);
    check(&relevant(citations, &view), &view)
}

/// Citations worth checking: local and placeholder URLs only count when
/// this session actually fetched from that host.
fn relevant(citations: Vec<Citation>, view: &FetchView) -> Vec<Citation> {
    citations
        .into_iter()
        .filter_map(|mut c| {
            c.urls.retain(|u| {
                !local_or_placeholder_host(&super::host_of(u)) || view.drew_on(u)
            });
            if c.urls.is_empty() {
                return None;
            }
            Some(c)
        })
        .collect()
}

/// The citation check of one final answer.
#[derive(Debug, Clone)]
pub struct AnswerCheck {
    pub results: Vec<(Citation, Verdict)>,
}

impl AnswerCheck {
    /// Problems to send back to the model (empty when the answer is fine).
    pub fn problems(&self) -> Vec<String> {
        let mut seen: HashSet<String> = HashSet::new();
        self.results
            .iter()
            .filter(|(c, v)| v.needs_correction(c.quote.is_some()))
            .filter_map(|(c, v)| flag_line(c, v))
            .filter(|line| seen.insert(line.clone()))
            .collect()
    }

    /// The note that sends the problems back to the model, if any.
    pub fn feedback(&self) -> Option<String> {
        let problems = self.problems();
        if problems.is_empty() {
            return None;
        }
        Some(format!(
            "<citation_check>\nThe harness checked the URLs and quotes in your answer against what this session fetched (WebFetch, pages open in the Browser, and shell commands such as curl or wget).\n{}\nCorrect the answer: cite the URL each quote was actually fetched from, fetch a page successfully before citing it, or drop the claim. Then give the corrected answer.\n</citation_check>",
            problems.join("\n")
        ))
    }

    pub fn footer(&self) -> String {
        footer(&self.results)
    }
}

/// Check a final answer. `None` when it cites nothing worth checking: no
/// URLs (no work is done), only local or placeholder URLs, or only bare
/// links in a session that fetched and searched nothing. `seen_in_context`
/// says whether the conversation (a tool result or the user) showed a URL.
pub fn check_answer(answer: &str, session_id: &str, cache_root: &Path, seen_in_context: impl Fn(&str) -> bool) -> Option<AnswerCheck> {
    if !answer.contains("http") {
        return None;
    }
    let citations = extract_citations(&prose_only(answer));
    if citations.is_empty() {
        return None;
    }
    let mut view = FetchView::for_session(session_id, cache_root);
    check_answer_with(citations, &mut view, seen_in_context)
}

fn check_answer_with(citations: Vec<Citation>, view: &mut FetchView, seen_in_context: impl Fn(&str) -> bool) -> Option<AnswerCheck> {
    let citations = relevant(citations, view);
    if citations.is_empty() || (view.is_empty() && citations.iter().all(|c| c.quote.is_none())) {
        return None;
    }
    for c in &citations {
        for u in &c.urls {
            if seen_in_context(u) {
                view.seen.insert(normalize_url(u));
            }
        }
    }
    Some(AnswerCheck { results: check(&citations, view) })
}

/// Whether a quote appears in what this session fetched from `url` (`None`
/// when the URL was never fetched successfully).
pub fn quote_status(session_id: &str, url: &str, quote: &str, cache_root: &Path) -> Option<bool> {
    let view = FetchView::for_session(session_id, cache_root);
    let texts = view.texts_for(url);
    if texts.is_empty() {
        return None;
    }
    Some(texts.iter().any(|t| quote_in_text(quote, t)))
}

/// One-line verdict for WebFetch's verify mode.
pub fn verify_one(url: &str, quote: &str, session_id: &str, cache_root: &Path) -> (bool, String) {
    let view = FetchView::for_session(session_id, cache_root);
    let citation = Citation { urls: vec![url.to_string()], quote: (!quote.trim().is_empty()).then(|| quote.to_string()), line: String::new() };
    let (c, verdict) = check(&[citation], &view).remove(0);
    match verdict {
        Verdict::Verified => (true, format!("Verified: the quote appears in what this session fetched from {url}.")),
        Verdict::Fetched => (true, format!("Fetched in this session: {url}.")),
        Verdict::NotFetched { .. } | Verdict::FetchFailed { .. } => {
            let detail = flag_line(&c, &verdict).unwrap_or_default();
            (false, format!("Not verified: {}. Open it first, then check the quote again.", detail.trim_start_matches("- ")))
        }
        Verdict::QuoteNotFound { .. } => {
            let detail = flag_line(&c, &verdict).unwrap_or_default();
            (false, format!("Not verified: {}. Quote the page verbatim, or drop the claim.", detail.trim_start_matches("- ")))
        }
    }
}

fn status_label(status: Option<u16>, via: &str) -> String {
    match status {
        Some(code) => format!("HTTP {code} via {via}"),
        None => format!("failed via {via}"),
    }
}

/// One flagged line, or `None` for a citation that checks out.
fn flag_line(c: &Citation, v: &Verdict) -> Option<String> {
    let url = c.urls.first().cloned().unwrap_or_default();
    let quote = c.quote.as_deref().map(|q| super::shorten(q, 90));
    let extra = |found_in: &Option<String>, close: &Option<String>| {
        let mut out = String::new();
        if let Some(other) = found_in {
            out.push_str(&format!("; the quote is in {other}, which was fetched"));
        }
        if let Some(close) = close {
            out.push_str(&format!("; a fetched page links to {close}"));
        }
        out
    };
    match v {
        Verdict::Verified | Verdict::Fetched => None,
        Verdict::NotFetched { seen, found_in, close } => Some(format!(
            "- {url}: not fetched this session ({}){}",
            if *seen { "only seen in search results or tool output" } else { "possibly invented" },
            extra(found_in, close)
        )),
        Verdict::FetchFailed { status, via, found_in, close } => Some(format!(
            "- {url}: never fetched successfully ({}){}",
            status_label(*status, via),
            extra(found_in, close)
        )),
        Verdict::QuoteNotFound { found_in: Some(other) } => Some(format!(
            "- {url}: quote found in {other}, not in the cited URL: \"{}\"",
            quote.unwrap_or_default()
        )),
        Verdict::QuoteNotFound { found_in: None } => {
            Some(format!("- {url}: quote not found in the fetched page: \"{}\"", quote.unwrap_or_default()))
        }
    }
}

/// The `Citation check:` footer; empty when nothing is cited.
pub fn footer(results: &[(Citation, Verdict)]) -> String {
    if results.is_empty() {
        return String::new();
    }
    let urls: HashSet<String> = results.iter().flat_map(|(c, _)| c.urls.iter().map(|u| normalize_url(u))).collect();
    let quotes = results.iter().filter(|(c, _)| c.quote.is_some()).count();
    let verified = results.iter().filter(|(_, v)| *v == Verdict::Verified).count();
    let mut flagged: Vec<String> = Vec::new();
    let mut lines: HashSet<String> = HashSet::new();
    for (c, v) in results {
        if let Some(line) = flag_line(c, v) {
            if lines.insert(line.clone()) {
                flagged.push(line);
            }
        }
    }
    let mut out = format!(
        "Citation check: {} source{} cited; {verified} of {quotes} quote{} found in pages fetched this session.",
        urls.len(),
        if urls.len() == 1 { "" } else { "s" },
        if quotes == 1 { "" } else { "s" }
    );
    if flagged.is_empty() {
        out.push_str(" Nothing flagged.");
    } else {
        out.push_str("\nFlagged (verify or drop these claims):\n");
        out.push_str(&flagged.join("\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "# select\n\nWaits on multiple concurrent branches, returning when the **first** branch completes, cancelling the remaining branches.\n\nSee [the tutorial](https://tokio.rs/tutorial) for more.";

    #[test]
    fn quotes_match_through_markup_and_ellipses() {
        assert!(quote_in_text("returning when the first branch completes", PAGE));
        assert!(quote_in_text("Waits on multiple concurrent branches … cancelling the remaining branches", PAGE));
        assert!(quote_in_text("See the tutorial for more", PAGE));
        assert!(!quote_in_text("returning when the last branch completes", PAGE));
        assert!(!quote_in_text("cancelling the remaining ... Waits on multiple", PAGE), "order matters");
        assert!(!quote_in_text("  ", PAGE));
    }

    #[test]
    fn a_quote_is_its_words_and_not_the_markup_around_them() {
        let page = "The **b**old choice: as much as is [necessary](https://d.example/necessary \"necessary (adj.)\"); see [Ada (language)](https://w.example/Ada_(programming_language)_today) and co\u{ad}operate, `snake_case`s.";
        for quote in ["The bold choice", "as much as is necessary; see Ada (language) and cooperate", "snake_cases"] {
            assert!(quote_in_text(quote, page), "{quote}");
        }
        for quote in ["as much as is needed", "programming language today", "necessary adj."] {
            assert!(!quote_in_text(quote, page), "{quote}");
        }
        // Tags within a word, as a command shows them.
        let mut view = FetchView::default();
        view.add_doc("https://d.example/a", "Bash (curl)", "<p><b>E</b>nough is e<i>nou</i>gh</p>");
        assert!(quote_in_text("Enough is enough", &view.docs[0].text));
    }

    #[test]
    fn a_page_the_browser_showed_is_a_fetch() {
        let (sid, root) = ("cite-browser-session", Path::new("/nonexistent"));
        let none = |_: &str| false;
        let order = "http://127.0.0.1:58114/orders/1042";
        record_failure(sid, order, Some(401), "Bash (curl)");
        let answer = format!("Signed in as another customer, {order} shows \"Jonas Weber, Birkenweg 7\".");
        let check = check_answer(&answer, sid, root, none).unwrap();
        assert!(check.problems()[0].contains("HTTP 401 via Bash (curl)"), "{:?}", check.problems());
        // Opened in the browser, by a helper as well.
        record_page(&format!("{sid}-sub-1-a"), order, Some(200), "Order 1042\nCustomer Jonas Weber\nBirkenweg 7, 24103 Kiel");
        record_page(sid, order, None, "Customer\nJonas Weber, Birkenweg 7, 24103 Kiel if (a <b && c> d) stays");
        assert!(check_answer(&answer, sid, root, none).unwrap().problems().is_empty());
        assert_eq!(quote_status(sid, order, "if (a <b && c> d) stays", root), Some(true));
        // What did not stand there is still found, and so is a page that failed.
        let wrong = check_answer(&format!("{order} shows \"Ines Moreno, Birkenweg 9\"."), sid, root, none).unwrap();
        assert!(wrong.problems()[0].contains("quote not found"), "{:?}", wrong.problems());
        let gone = "http://127.0.0.1:58114/orders/1044";
        record_page(sid, gone, Some(404), "no such order");
        assert!(check_answer(&format!("The list is at {gone}."), sid, root, none).unwrap().problems()[0].contains("HTTP 404 via Browser"));
        // Read again without its status, it is what it was.
        record_page(sid, gone, None, "no such order");
        assert_eq!(quote_status(sid, gone, "no such order", root), None);
        // Reported as the error it is, it is no source that failed.
        for said in [format!("- {gone} answers 404."), format!("- Without a cookie {order} gives 401: \"Please sign in\"")] {
            let problems = check_answer(&said, sid, root, none).unwrap().problems();
            assert!(problems.is_empty(), "{said}: {problems:?}");
        }
    }

    #[test]
    fn an_address_that_answers_with_an_error_may_be_reported_as_that() {
        let mut view = FetchView::default();
        view.add_failure("https://a.example/x", Some(401), "Bash (curl)");
        view.add_failure("https://a.example/401", Some(401), "Bash (curl)");
        let of = |answer: &str| check(&extract_citations(answer), &view)[0].1.clone();
        assert_eq!(of("https://a.example/x answers (401)"), Verdict::Fetched);
        assert!(matches!(of("https://a.example/x answers"), Verdict::FetchFailed { status: Some(401), .. }));
        assert!(matches!(of("See https://a.example/401"), Verdict::FetchFailed { .. }), "the address says nothing");
    }

    #[test]
    fn a_page_of_what_is_built_here_vouches_for_no_other() {
        let mut view = FetchView::default();
        view.docs.push(Doc { url: "http://localhost:3000/".into(), via: BROWSER.into(), text: "Hello".into(), raw: "Hello".into() });
        let cites = |a: &str| extract_citations(a);
        assert!(check_answer_with(cites("It runs at http://localhost:3000/ , settings at http://localhost:3000/settings"), &mut view, |_| false).unwrap().problems().is_empty());
        assert!(check_answer_with(cites("Settings: http://localhost:3000/settings"), &mut view, |_| false).is_none());
    }

    #[test]
    fn extracts_quotes_and_urls_per_line() {
        let report = "Summary\n- select! cancels the others — \"cancelling the remaining branches\" — https://docs.rs/tokio/latest/tokio/macro.select.html.\n- Made-up claim “this API was removed in 2025” (https://example.com/fake)\n\nSources\n1. Tokio docs — https://docs.rs/tokio/latest/tokio/macro.select.html\n2. https://tokio.rs/tutorial";
        let cites = extract_citations(report);
        assert_eq!(cites.len(), 4, "{cites:?}");
        assert_eq!(cites[0].quote.as_deref(), Some("cancelling the remaining branches"));
        assert_eq!(cites[0].urls, vec!["https://docs.rs/tokio/latest/tokio/macro.select.html"]);
        assert_eq!(cites[1].urls, vec!["https://example.com/fake"]);
        assert_eq!(cites[2].quote, None);
        assert_eq!(cites[3].urls, vec!["https://tokio.rs/tutorial"]);
        assert!(extract_citations("no links at all").is_empty());
    }

    fn view_with_select() -> FetchView {
        let mut view = FetchView::default();
        view.add_doc("https://docs.rs/select", "WebFetch", PAGE);
        view.seen.insert(normalize_url("https://seen.example/only"));
        view
    }

    #[test]
    fn check_flags_unfetched_and_misquoted() {
        let report = "- \"cancelling the remaining branches\" https://docs.rs/select\n- \"branches are run in sequence order\" https://docs.rs/select\n- \"some invented fact here\" https://invented.dev/fake\n- https://seen.example/only\n- https://docs.rs/select";
        let results = check(&extract_citations(report), &view_with_select());
        let verdicts: Vec<Verdict> = results.iter().map(|(_, v)| v.clone()).collect();
        assert_eq!(
            verdicts,
            vec![
                Verdict::Verified,
                Verdict::QuoteNotFound { found_in: None },
                Verdict::NotFetched { seen: false, found_in: None, close: None },
                Verdict::NotFetched { seen: true, found_in: None, close: None },
                Verdict::Fetched,
            ]
        );
        let text = footer(&results);
        assert!(text.starts_with("Citation check: 3 sources cited; 1 of 3 quotes found"), "{text}");
        assert!(text.contains("https://invented.dev/fake: not fetched this session (possibly invented)"));
        assert!(text.contains("https://seen.example/only: not fetched this session (only seen in search results or tool output)"));
        assert!(text.contains("quote not found in the fetched page: \"branches are run in sequence order\""));
        assert_eq!(footer(&[]), "");
    }

    #[test]
    fn verification_covers_every_fetch_method_and_names_where_a_quote_really_is() {
        let feed = "<feed><entry><title>Announcing Rust 1.100.0</title><link href=\"https://blog.rust-lang.org/2026/11/12/Rust-1.100.0/\"/><content type=\"html\">&lt;p&gt;The Rust team is happy to announce a new version, Rust 1.100.0.&lt;/p&gt;</content></entry><entry><link href=\"/2026/10/01/Rust-1.99.0/\"/></entry></feed>";
        let mut view = FetchView::default();
        view.add_doc("https://blog.rust-lang.org/feed.xml", "Bash (curl)", feed);
        view.add_failure("https://blog.rust-lang.org/2026-11-12/Rust-1.100.0/", Some(404), "Bash (curl)");
        let quote = "The Rust team is happy to announce a new version, Rust 1.100.0";
        let cite = |url: &str| vec![Citation { urls: vec![url.to_string()], quote: Some(quote.into()), line: String::new() }];
        // Correct URL of the document the quote came from: verified.
        assert_eq!(check(&cite("https://blog.rust-lang.org/feed.xml"), &view)[0].1, Verdict::Verified);
        // The trial: a guessed URL that only 404'd, quote really from the feed.
        let wrong = check(&cite("https://blog.rust-lang.org/2026-11-12/Rust-1.100.0/"), &view);
        assert_eq!(
            wrong[0].1,
            Verdict::FetchFailed {
                status: Some(404),
                via: "Bash (curl)".into(),
                found_in: Some("https://blog.rust-lang.org/feed.xml".into()),
                close: Some("https://blog.rust-lang.org/2026/11/12/Rust-1.100.0/".into()),
            }
        );
        let line = flag_line(&wrong[0].0, &wrong[0].1).unwrap();
        assert!(line.contains("never fetched successfully (HTTP 404 via Bash (curl))"), "{line}");
        assert!(line.contains("the quote is in https://blog.rust-lang.org/feed.xml"), "{line}");
        assert!(line.contains("a fetched page links to https://blog.rust-lang.org/2026/11/12/Rust-1.100.0/"), "{line}");
        // Never fetched at all, though the feed links to it.
        let unfetched = check(&cite("https://blog.rust-lang.org/2026/11/12/Rust-1.100.0/"), &view);
        assert!(matches!(&unfetched[0].1, Verdict::NotFetched { found_in: Some(f), .. } if f.ends_with("feed.xml")), "{unfetched:?}");
        // Fetched, but the quote is only in another document.
        view.add_doc("https://blog.rust-lang.org/2026/11/12/Rust-1.100.0/", "WebFetch", "Rust 1.100.0 stabilizes let chains.");
        let elsewhere = check(&cite("https://blog.rust-lang.org/2026/11/12/Rust-1.100.0/"), &view);
        assert_eq!(elsewhere[0].1, Verdict::QuoteNotFound { found_in: Some("https://blog.rust-lang.org/feed.xml".into()) });
        assert!(flag_line(&elsewhere[0].0, &elsewhere[0].1).unwrap().contains("quote found in https://blog.rust-lang.org/feed.xml, not in the cited URL"));
        // Attributed to both on its line: allowed.
        let both = vec![Citation {
            urls: vec!["https://blog.rust-lang.org/2026/11/12/Rust-1.100.0/".into(), "https://blog.rust-lang.org/feed.xml".into()],
            quote: Some(quote.into()),
            line: String::new(),
        }];
        assert_eq!(check(&both, &view)[0].1, Verdict::Verified);
    }

    #[test]
    fn a_missing_page_gets_the_sites_own_links_to_similar_ones() {
        let index = r#"<a href="/guide/install-linux.html">Linux</a><a href="/guide/install-windows">Windows</a><a href="/about">About</a>
            <a href="https://other.example/install-linux">x</a><link href="/install-linux.css"><a href="/guide/install-linux.html#two">again</a>"#;
        let pages = vec![("https://www.a.example/guide/".to_string(), index.to_string())];
        assert_eq!(
            similar_links("https://a.example/docs/linux-install", &pages, 5),
            vec!["https://www.a.example/guide/install-linux.html", "https://www.a.example/guide/install-windows"]
        );
        assert!(similar_links("https://a.example/pricing", &pages, 5).is_empty(), "nothing alike is not offered");
        // What a wiki links on the missing page itself is no other page.
        let missing = [("https://w.example/wiki/Maya_long_count".to_string(), "<a href=\"/wiki/Special:WhatLinksHere/Maya_long_count\">links</a> <a href=\"/wiki/Long_Count\">Long Count</a>".to_string())];
        assert_eq!(similar_links("https://w.example/wiki/Maya_long_count", &missing, 5), ["https://w.example/wiki/Long_Count"]);
    }

    #[test]
    fn close_links_are_generic_path_similarity_on_the_same_site() {
        let mut view = FetchView::default();
        view.add_doc(
            "https://docs.example.org/index.html",
            "WebFetch",
            "[Install](https://docs.example.org/v2/guide/install-linux) [Other](https://docs.example.org/v2/api/) [Elsewhere](https://other.site/v2/guide/install-linux)",
        );
        assert_eq!(view.close_link("https://docs.example.org/guide/v2/install_linux"), Some("https://docs.example.org/v2/guide/install-linux".into()));
        assert_eq!(view.close_link("https://docs.example.org/v3/tutorial/start"), None);
        assert_eq!(view.close_link("https://unrelated.example/v2/guide/install-linux"), None, "other site");
        assert_eq!(view.close_link("https://docs.example.org/x"), None, "too little to match on");
    }

    #[test]
    fn answers_without_checkable_citations_cost_nothing() {
        let mut view = FetchView::default();
        let seen = |_: &str| false;
        assert!(check_answer("Fixed the bug; tests pass.", "s", Path::new("/nonexistent"), seen).is_none());
        let cites = extract_citations(&prose_only("Server runs at http://localhost:3000/api\n```\ncurl https://api.github.com/x\n```"));
        assert!(check_answer_with(cites, &mut view, seen).is_none(), "local URL and code block are not citations");
        // A bare link with no research this session: not checked.
        let cites = extract_citations("See https://doc.rust-lang.org/book/");
        assert!(check_answer_with(cites, &mut view, seen).is_none());
        // A quote with no research at all: checked and flagged.
        let cites = extract_citations("\"this is surely what the page says\" https://doc.rust-lang.org/book/");
        let check = check_answer_with(cites, &mut view, seen).unwrap();
        assert_eq!(check.problems().len(), 1);
        assert!(check.feedback().unwrap().starts_with("<citation_check>\n"));
        // A bare link the conversation showed is listed in the footer but not sent back.
        view.add_doc("https://docs.rs/select", "WebFetch", PAGE);
        let cites = extract_citations("Docs: https://github.com/tokio-rs/tokio and https://docs.rs/select");
        let check = check_answer_with(cites, &mut view, |u| u.contains("github.com")).unwrap();
        assert!(check.problems().is_empty(), "{:?}", check.problems());
        assert!(check.feedback().is_none());
        assert!(check.footer().contains("only seen in search results or tool output"), "{}", check.footer());
    }

    #[test]
    fn session_registry_and_cache_back_the_check() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let entry = PageEntry {
            schema: 1,
            kind: "page".into(),
            url: normalize_url("https://docs.rs/select"),
            final_url: "https://docs.rs/select/latest".into(),
            fetched_at: "2026-12-23T10:00:00Z".into(),
            validated_at: "2026-12-23T10:00:00Z".into(),
            ttl_secs: 60,
            etag: None,
            last_modified: None,
            content_type: "text/html".into(),
            title: Some("select | The Book of Crates".into()),
            text: PAGE.into(),
            full_text: None,
            session: "other-session".into(),
        };
        super::super::cache::save_page(root, &entry).unwrap();
        let sid = "cite-test-session";
        // Cached by another session but not fetched by this one.
        assert!(!verify_one("https://docs.rs/select", "first branch completes", sid, root).0);
        record_fetch(&format!("{sid}-sub-1-abc"), "https://docs.rs/select", "https://docs.rs/select/latest", "https://docs.rs/select");
        // A subagent's fetch counts for its whole tree, under either URL.
        let (ok, msg) = verify_one("https://docs.rs/select/latest", "first branch completes", sid, root);
        assert!(ok, "{msg}");
        // Its title was shown as well.
        assert!(verify_one("https://docs.rs/select", "select | The Book of Crates", sid, root).0);
        let (ok, msg) = verify_one("https://docs.rs/select", "the last branch", sid, root);
        assert!(!ok && msg.contains("quote not found"), "{msg}");
        record_seen(sid, ["https://seen.example/x"]);
        assert!(verify_one("https://seen.example/x", "", sid, root).1.contains("only seen in search results"));
        let results = check_report("\"first branch completes\" https://docs.rs/select", sid, root);
        assert_eq!(results[0].1, Verdict::Verified);
        // Shell fetches and failures land in the same record.
        let fetches = shell_fetch::analyze("curl -s https://news.example.net/feed", "<rss><item>Version 9 ships today with faster builds</item></rss>", "", Some(0));
        record_shell(sid, &fetches, "<rss><item>Version 9 ships today with faster builds</item></rss>");
        assert_eq!(quote_status(sid, "https://news.example.net/feed", "Version 9 ships today", root), Some(true));
        record_failure(sid, "https://news.example.net/missing", Some(404), "WebFetch");
        let (ok, msg) = verify_one("https://news.example.net/missing", "x y z", sid, root);
        assert!(!ok && msg.contains("HTTP 404 via WebFetch"), "{msg}");
        assert_eq!(quote_status(sid, "https://news.example.net/missing", "x", root), None);
    }
}
