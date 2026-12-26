//! WebFetch and WebSearch tools: the network side and the text the model
//! sees. Parsing, ranking, extraction, caching and citation logic live in
//! `crate::research` and are tested there without a network.

use super::{ToolContext, ToolOutcome};
use crate::research::backends::{self, BackendKind, Method, Outcome};
use crate::research::chain::{self, Pace, Report};
use crate::research::cache::{self, PageDecision, PageEntry, SearchEntry};
use crate::research::rank::{self, Ranked};
use crate::research::{self, chunks, citations, html, pdf, registry, ResearchConfig, SearchQuery};
use futures_util::future::BoxFuture;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const SEARCH_LIMIT: usize = 8;
/// Pages up to this many chars are returned whole.
const WHOLE_PAGE: usize = 16_000;
/// Default length of one read (offset / no prompt).
const READ_WINDOW: usize = 12_000;
const MAX_READ: usize = 40_000;
/// Chars of best-matching sections shown for a prompt on a large page.
const CHUNK_BUDGET: usize = 9_000;
const CHUNK_TARGET: usize = 1_200;
const MAX_BODY: usize = 10 * 1024 * 1024;
/// A near-identical query in the same session within this window reuses
/// the earlier results instead of searching again.
const DEDUPE_WINDOW: Duration = Duration::from_secs(30 * 60);
const DEDUPE_SIMILARITY: f64 = 0.8;
/// Least time between two requests to an endpoint made for agents, which
/// expects a few a second (`min_interval_ms` holds for the others).
const AGENT_ENDPOINT_INTERVAL: Duration = Duration::from_millis(400);

fn meccha_ua() -> String {
    format!("Meccha/{} (terminal coding agent)", crate::config::VERSION)
}

fn search_client(kind: Option<BackendKind>) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder().connect_timeout(Duration::from_secs(3)).timeout(Duration::from_secs(12)).user_agent(meccha_ua());
    if kind == Some(BackendKind::Exa) {
        // Its keyless access is documented for IPv4 connections only.
        builder = builder.local_address(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
    }
    builder.build().map_err(|e| format!("Cannot build HTTP client: {e}"))
}

/// Hosts equal apart from a leading `www.`.
fn same_site(a: &reqwest::Url, b: &reqwest::Url) -> bool {
    let host = |u: &reqwest::Url| u.host_str().unwrap_or("").trim_start_matches("www.").to_ascii_lowercase();
    host(a) == host(b)
}

/// Follows redirects within a site; a redirect to another host is returned
/// to the caller (it may need its own permission).
pub(super) fn fetch_client() -> Result<reqwest::Client, String> {
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 10 {
            return attempt.error("too many redirects");
        }
        let same = attempt.previous().first().map(|first| same_site(first, attempt.url())).unwrap_or(true);
        if same {
            attempt.follow()
        } else {
            attempt.stop()
        }
    });
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(40))
        .user_agent(meccha_ua())
        .redirect(policy)
        // Local and private addresses only for hosts the egress gate let
        // through, checked on the address actually connected to (V2).
        .dns_resolver(std::sync::Arc::new(crate::security::egress::GuardedResolver))
        .build()
        .map_err(|e| format!("Cannot build HTTP client: {e}"))
}

// ── WebSearch ───────────────────────────────────────────────────────────

/// The error for a search without results. Only an engine that answered
/// says anything about the query.
fn nothing_found(report: &crate::research::chain::Report) -> String {
    let tried = if report.problems.is_empty() { String::new() } else { format!(" ({})", report.problems.join("; ")) };
    if report.answered == 0 {
        return format!("WebSearch got no answer from any search engine{tried}. This says nothing about the query: the engines, or the network, could not be reached just now. Retry the same search shortly, or WebFetch a known source directly.");
    }
    format!("WebSearch found no results{tried}. Try shorter, broader terms, or WebFetch a known source directly (official docs, docs.rs/<crate>, pypi.org/project/<name>, the project's GitHub).")
}

struct RecentSearch {
    root: String,
    query: String,
    at: Instant,
    output: String,
}

fn recent_searches() -> &'static Mutex<Vec<RecentSearch>> {
    static RECENT: OnceLock<Mutex<Vec<RecentSearch>>> = OnceLock::new();
    RECENT.get_or_init(|| Mutex::new(Vec::new()))
}

/// An earlier near-identical search in this session: (its query, output).
fn recent_duplicate(root: &str, query: &str, now: Instant) -> Option<(String, String)> {
    let recent = recent_searches().lock().unwrap_or_else(|p| p.into_inner());
    recent
        .iter()
        .rev()
        .filter(|r| r.root == root && now.duration_since(r.at) < DEDUPE_WINDOW)
        .find(|r| research::normalize_query(&r.query) == research::normalize_query(query) || research::query_similarity(&r.query, query) >= DEDUPE_SIMILARITY)
        .map(|r| (r.query.clone(), r.output.clone()))
}

fn remember_search(root: &str, query: &str, output: &str) {
    let mut recent = recent_searches().lock().unwrap_or_else(|p| p.into_inner());
    recent.retain(|r| r.at.elapsed() < DEDUPE_WINDOW);
    recent.push(RecentSearch { root: root.to_string(), query: query.to_string(), at: Instant::now(), output: output.to_string() });
}

/// Insert a note under the first line ("Search results for: …").
fn with_note(output: &str, note: &str) -> String {
    match output.split_once('\n') {
        Some((first, rest)) => format!("{first}\n{note}\n{rest}"),
        None => format!("{output}\n{note}"),
    }
}

/// Ask one backend, keeping requests to it apart, and record its health.
async fn query_backend(kind: BackendKind, search: &SearchQuery, cfg: &ResearchConfig) -> Outcome {
    let client = match search_client(Some(kind)) {
        Ok(client) => client,
        Err(_) => return Outcome::Failed("no HTTP client".into()),
    };
    let request = backends::build_request(kind, search, cfg);
    let interval = match kind {
        BackendKind::Exa | BackendKind::Parallel | BackendKind::You | BackendKind::Firecrawl => AGENT_ENDPOINT_INTERVAL.min(Duration::from_millis(cfg.min_interval_ms)),
        _ => Duration::from_millis(cfg.min_interval_ms),
    };
    let wait = backends::health().lock().unwrap_or_else(|p| p.into_inner()).reserve(kind, Instant::now(), interval);
    if !wait.is_zero() {
        tokio::time::sleep(wait).await;
    }
    let (mut outcome, mut retry_after) = send_search(&client, &request, kind).await;
    // DuckDuckGo's lite page is a second layout of the same backend: worth
    // one try when the main page parsed to nothing (not when blocked).
    if kind == BackendKind::DuckDuckGo && outcome == Outcome::Empty {
        let lite = backends::Request { url: request.url.replace("html.duckduckgo.com/html/", "lite.duckduckgo.com/lite/"), ..request };
        (outcome, retry_after) = send_search(&client, &lite, kind).await;
    }
    backends::health()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .record(kind, &outcome, retry_after, Instant::now(), backends::random_jitter());
    outcome
}

/// The answer, and how long the service asked to be left alone.
async fn send_search(client: &reqwest::Client, request: &backends::Request, kind: BackendKind) -> (Outcome, Option<Duration>) {
    let mut builder = match &request.method {
        Method::Get => client.get(&request.url),
        Method::Post(body) => client.post(&request.url).json(body),
    };
    for (name, value) in &request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    match builder.send().await {
        Err(err) if err.is_timeout() => (Outcome::Failed("timed out".into()), None),
        Err(err) if err.is_connect() => (Outcome::Failed("could not connect".into()), None),
        Err(_) => (Outcome::Failed("request failed".into()), None),
        Ok(response) => {
            let status = response.status().as_u16();
            let retry_after = header_value(&response, reqwest::header::RETRY_AFTER).and_then(|v| v.trim().parse().ok()).map(Duration::from_secs);
            let body = response.text().await.unwrap_or_default();
            (backends::classify(kind, status, &body), retry_after)
        }
    }
}

async fn run_chain(cfg: &ResearchConfig, search: &SearchQuery) -> Report {
    let kinds = backends::chain(cfg, backends::looks_paper_query(&search.text));
    chain::run(&kinds, search, backends::health(), Pace::default(), |kind| query_backend(kind, search, cfg)).await
}

async fn get_json(client: &reqwest::Client, url: &str) -> Option<String> {
    let response = client
        .get(url)
        .header(reqwest::header::USER_AGENT, meccha_ua())
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    response.text().await.ok()
}

/// The registry block for a package question, if the registry knows it.
async fn lookup_package(client: &reqwest::Client, package: Option<registry::PackageQuery>, deps: &[registry::LockedDep]) -> Option<String> {
    let package = package?;
    let body = get_json(client, &registry::registry_url(&package)).await?;
    let info = registry::parse_registry(&package, &body)?;
    let locked = deps
        .iter()
        .find(|d| d.eco == package.eco && d.name.eq_ignore_ascii_case(&package.name))
        .map(|d| d.version.as_str());
    Some(registry::format_package(&info, locked))
}

pub fn format_search_output(
    query: &str,
    results: &[Ranked],
    sources: &str,
    registry_block: Option<&str>,
    cached: Option<&str>,
    omitted: usize,
) -> String {
    let mut out = format!("Search results for: {query}\n");
    if !sources.is_empty() {
        out.push_str(&format!("Sources: {sources}\n"));
    }
    if let Some(label) = cached {
        out.push_str(&format!("{label}\n"));
    }
    out.push('\n');
    if let Some(block) = registry_block {
        out.push_str(block);
        out.push_str("\n\n");
    }
    for (i, r) in results.iter().enumerate() {
        out.push_str(&format!("{}. {}\n   {}\n", i + 1, r.title, r.url));
        if !r.snippet.is_empty() {
            out.push_str(&format!("   {}\n", r.snippet));
        }
        let mut meta = format!("   via {}", r.backends.join("+"));
        if let Some(date) = &r.date {
            meta.push_str(&format!(" · {date}"));
        }
        out.push_str(&meta);
        out.push_str("\n\n");
    }
    if omitted > 0 {
        out.push_str(&format!("({omitted} lower-ranked results not shown; narrow the query or use allowed_domains to see others.)\n"));
    }
    out.trim_end().to_string()
}

fn string_list(input: &Value, key: &str) -> Vec<String> {
    input
        .get(key)
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.trim().to_string())).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default()
}

pub fn web_search<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(async move {
        let found = web_search_unboxed(ctx, input).await;
        if found.is_error || input.get("pictures").and_then(Value::as_bool) != Some(true) {
            return found;
        }
        // The pages found, in their order: the lines that are only an address.
        let pages: Vec<String> = found.output.lines().map(str::trim).filter(|l| l.starts_with("http") && !l.contains(' ')).map(str::to_string).collect();
        with_pictures(ctx, found, input["query"].as_str().unwrap_or(""), &pages).await
    })
}

/// `outcome` with the pictures of `pages` under it.
async fn with_pictures(ctx: &ToolContext, mut outcome: ToolOutcome, query: &str, pages: &[String]) -> ToolOutcome {
    let seen = super::pictures::gather(ctx, query, pages).await;
    outcome.output = format!("{}\n\n{}", outcome.output.trim_end(), seen.output);
    outcome.image = seen.image;
    outcome
}

/// Whether all of `query` is the path of a file or folder: no engine knows
/// it, and what somebody's folders are called is nobody else's business.
pub(crate) fn is_path(query: &str) -> bool {
    let query = query.trim().trim_matches(['"', '\'', '`']);
    let drive = matches!(query.as_bytes(), [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic());
    let rooted = query.starts_with('/') && query.trim_end_matches('/').matches('/').count() >= 3;
    !query.contains(char::is_whitespace) && (drive || rooted || ["~/", "./", "../", "file:/"].iter().any(|start| query.starts_with(start)))
}

async fn web_search_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(query) = input.get("query").and_then(|v| v.as_str()).map(str::trim).filter(|q| !q.is_empty()) else {
        return ToolOutcome::err("WebSearch requires 'query'.");
    };
    if is_path(query) {
        return ToolOutcome::err(format!("Not searched: {query} is a path, and the web does not know it. Read opens a file on this machine and Glob finds one. To learn about something of that name on the web, search for it in words."));
    }
    let (allowed, blocked) = (string_list(input, "allowed_domains"), string_list(input, "blocked_domains"));
    if !allowed.is_empty() && !blocked.is_empty() {
        return ToolOutcome::err("WebSearch: allowed_domains and blocked_domains cannot be combined; use one.");
    }
    let search = SearchQuery::parse(query, &allowed, &blocked);
    let full_query = search.with_sites();
    let root = research::session_root(&ctx.session_id).to_string();
    if let Some((earlier, output)) = recent_duplicate(&root, &full_query, Instant::now()) {
        return ToolOutcome::ok(with_note(
            &output,
            &format!("Same results as the near-identical search \"{earlier}\" earlier in this session (not searched again). Change the terms substantially, or WebFetch a result to go deeper."),
        ));
    }
    let cfg = ResearchConfig::load();
    let cache_root = cache::cache_root(&ctx.cwd, &ctx.session_dir);
    let deps = registry::locked_deps(&ctx.cwd);
    let dep_versions = registry::dep_versions_for(query, &deps);
    let key = research::normalize_query(&full_query);
    let now = chrono::Utc::now();
    if let Some(entry) = cache::load_search(&cache_root, &key).filter(|e| cache::search_usable(e, now, &dep_versions)) {
        let results = entry.results.clone();
        let label = format!(
            "Cache hit: results from {} ({}); the cache refreshes after its TTL.",
            research::age_label(&entry.fetched_at, now),
            entry.fetched_at.chars().take(16).collect::<String>().replace('T', " ")
        );
        let shown: Vec<Ranked> = results.iter().take(SEARCH_LIMIT).cloned().collect();
        citations::record_seen(&ctx.session_id, shown.iter().map(|r| r.url.as_str()));
        let output = format_search_output(
            query,
            &shown,
            &entry.backends.join(", "),
            entry.registry.as_deref(),
            Some(&label),
            results.len().saturating_sub(SEARCH_LIMIT),
        );
        remember_search(&root, &full_query, &output);
        return ToolOutcome::ok(output);
    }
    let client = match search_client(None) {
        Ok(c) => c,
        Err(e) => return ToolOutcome::err(e),
    };
    let package = registry::detect(query, &deps);
    // The registry gets no longer than a search normally takes.
    let lookup = async { tokio::time::timeout(Duration::from_secs(3), lookup_package(&client, package, &deps)).await.ok().flatten() };
    let (chain, registry_block) = tokio::join!(run_chain(&cfg, &search), lookup);
    let results = rank::merge_rank(&chain.lists, &search.text, &cfg);
    if results.is_empty() && registry_block.is_none() {
        return ToolOutcome::err(nothing_found(&chain));
    }
    let mut sources = chain.used.join(", ");
    if !chain.problems.is_empty() {
        if !sources.is_empty() {
            sources.push_str(" · ");
        }
        sources.push_str(&chain.problems.join(", "));
    }
    let shown: Vec<Ranked> = results.iter().take(SEARCH_LIMIT).cloned().collect();
    citations::record_seen(&ctx.session_id, shown.iter().map(|r| r.url.as_str()));
    let mut output = format_search_output(query, &shown, &sources, registry_block.as_deref(), None, results.len().saturating_sub(SEARCH_LIMIT));
    let off_topic = chain.good == 0 && !results.is_empty();
    if off_topic {
        output = with_note(&output, "No result covers most of the query's words, so these may be off topic. Rephrase with the terms a page on the subject would use, or fewer of them, before relying on these.");
    }
    let ttl = if research::is_volatile_query(query) {
        cfg.search_ttl_secs.min(research::VOLATILE_SEARCH_TTL_SECS)
    } else {
        cfg.search_ttl_secs
    };
    // An off-topic or partial answer is not worth keeping.
    if chain.good > 0 && ttl > 0 {
        let entry = SearchEntry {
            schema: cache::SEARCH_SCHEMA,
            kind: "search".into(),
            query: full_query.clone(),
            key,
            fetched_at: now.to_rfc3339(),
            ttl_secs: ttl,
            dep_versions,
            backends: chain.used.iter().map(|u| u.split(' ').next().unwrap_or("").to_string()).collect(),
            results: results.into_iter().take(SEARCH_LIMIT * 2).collect(),
            registry: registry_block,
        };
        let _ = cache::save_search(&cache_root, &entry);
    }
    remember_search(&root, &full_query, &output);
    ToolOutcome::ok(output)
}

// ── WebFetch ────────────────────────────────────────────────────────────

/// Known-site rewrites: GitHub file pages to the raw file.
pub fn rewrite_url(url: &str) -> Option<(String, &'static str)> {
    let parsed = reqwest::Url::parse(url).ok()?;
    let host = parsed.host_str()?.trim_start_matches("www.");
    if host == "github.com" {
        let segs: Vec<&str> = parsed.path().trim_matches('/').split('/').collect();
        if segs.len() >= 5 && segs[2] == "blob" {
            return Some((
                format!("https://raw.githubusercontent.com/{}/{}/{}", segs[0], segs[1], segs[3..].join("/")),
                "GitHub file page rewritten to the raw file",
            ));
        }
    }
    None
}

fn header_value(response: &reqwest::Response, name: reqwest::header::HeaderName) -> Option<String> {
    response.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_string)
}

fn status_hint(status: u16) -> &'static str {
    match status {
        401 | 403 => "The site refused automated access, and that is its decision to make: do not ask for its pages again under another client name or with another tool. Find the same facts in another source (official docs, the project's repository, its /llms.txt), or search for the page title.",
        404 | 410 => "The page does not exist. Check the URL, or WebSearch for the page instead of guessing URLs.",
        429 => "The site is rate limiting. Use another source, or fetch this site again later.",
        500..=599 => "The server failed. Retry later or use another source.",
        _ => "Try another source for the same information.",
    }
}

/// The error for an HTTP failure. A 404/410 names a similar link a page
/// fetched earlier in this session contains (`close`), else the site's own
/// links that look nearest (`site`), when there are any.
pub fn not_found_message(code: u16, url: &str, close: Option<String>, site: &[String]) -> String {
    let missing = code == 404 || code == 410;
    match close.filter(|_| missing) {
        Some(close) => format!("WebFetch got HTTP {code} for {url}. A page fetched earlier this session links to {close}; that is probably the page meant."),
        None if missing && !site.is_empty() => format!(
            "WebFetch got HTTP {code} for {url}. The page does not exist. Real links on that site with the most similar names:\n- {}\nIf none is the page meant, WebSearch for it (allowed_domains keeps to that site) instead of guessing URLs.",
            site.join("\n- ")
        ),
        None => format!("WebFetch got HTTP {code} for {url}. {}", status_hint(code)),
    }
}

/// The folders above a URL's page, nearest first, ending with the site's
/// front page; at most three.
fn parent_urls(url: &str) -> Vec<String> {
    let Ok(mut parsed) = reqwest::Url::parse(url) else { return Vec::new() };
    parsed.set_query(None);
    parsed.set_fragment(None);
    let segments: Vec<String> = parsed.path().split('/').filter(|s| !s.is_empty()).map(str::to_string).collect();
    let mut out: Vec<String> = Vec::new();
    for keep in (0..segments.len()).rev() {
        parsed.set_path(&if keep == 0 { "/".to_string() } else { format!("/{}/", segments[..keep].join("/")) });
        out.push(parsed.to_string());
    }
    if out.len() > 3 {
        out.drain(2..out.len() - 1);
    }
    out
}

/// Real pages of the site a missing URL is on, read from its error page and
/// the folders above it. Same host and client as the fetch that failed, one
/// short round, no search service told.
async fn nearby_links(client: &reqwest::Client, url: &str, error_page: String) -> Vec<String> {
    const MAX_LISTING: usize = 2 * 1024 * 1024;
    let parents = parent_urls(url);
    let read = |parent: String| async move {
        let response = client.get(&parent).timeout(Duration::from_secs(4)).send().await.ok()?;
        let html = header_value(&response, reqwest::header::CONTENT_TYPE).map(|t| t.contains("html")).unwrap_or(false);
        if !response.status().is_success() || !html {
            return None;
        }
        let base = response.url().to_string();
        let (body, _) = read_limited(response, MAX_LISTING).await.ok()?;
        Some((base, String::from_utf8_lossy(&body).to_string()))
    };
    let mut pages: Vec<(String, String)> = futures_util::future::join_all(parents.into_iter().map(read)).await.into_iter().flatten().collect();
    pages.push((url.to_string(), error_page));
    citations::similar_links(url, &pages, 5)
}

enum Fetched {
    Entry(PageEntry, String),
    /// A finished answer (redirect notice); not an error.
    Message(String),
    Error(String),
}

pub(super) async fn read_limited(mut response: reqwest::Response, max: usize) -> Result<(Vec<u8>, bool), String> {
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if body.len() + chunk.len() > max {
                    body.extend_from_slice(&chunk[..max - body.len()]);
                    return Ok((body, true));
                }
                body.extend_from_slice(&chunk);
            }
            Ok(None) => return Ok((body, false)),
            Err(err) => return Err(format!("Cannot read the response body: {err}")),
        }
    }
}

/// A page with less text than this may be mostly built by its scripts.
const SPARSE_PAGE: usize = 1000;
const SCRIPTED_NOTE: &str = "\n\n[This page also runs scripts, which WebFetch does not: text and links they add are missing above. A real browser (Browser) shows them.]";

/// Turn a response body into a cache entry's text.
pub fn page_text(content_type: &str, bytes: &[u8], final_url: &str, raw: bool) -> Result<(Option<String>, String, Option<String>), String> {
    if pdf::is_pdf(content_type, bytes) {
        return match pdf::extract_text(bytes) {
            Some(text) => Ok((None, text, None)),
            None => Err(format!(
                "This PDF has no extractable text layer for WebFetch (scanned pages or custom font encodings). Look for an HTML or text version instead{}.",
                if final_url.contains("arxiv.org/pdf/") { " (for arXiv, the /abs/ or /html/ page of the same id)" } else { " (the paper's landing page, an arXiv /abs/ page, or the project's docs)" }
            )),
        };
    }
    let lower_ct = content_type.to_ascii_lowercase();
    let text = String::from_utf8_lossy(bytes).to_string();
    let head = text.trim_start().chars().take(200).collect::<String>().to_ascii_lowercase();
    let is_html = lower_ct.contains("html") || head.starts_with("<!doctype html") || head.starts_with("<html");
    if is_html {
        let base = reqwest::Url::parse(final_url).ok();
        let extracted = html::extract(&text, base.as_ref(), false);
        let full = if raw { Some(html::extract(&text, base.as_ref(), true).text) } else { None };
        // With this little text, what a page's scripts add may be all that
        // matters: say it is missing, or it reads as not being there.
        let note = |text: String| if extracted.scripted && text.chars().count() < SPARSE_PAGE { format!("{text}{SCRIPTED_NOTE}") } else { text };
        return Ok((extracted.title.clone(), note(extracted.text.clone()), full.map(note)));
    }
    let textual = lower_ct.is_empty()
        || lower_ct.starts_with("text/")
        || ["json", "xml", "javascript", "yaml", "toml", "csv", "markdown", "x-sh", "x-python"].iter().any(|t| lower_ct.contains(t));
    let binary = bytes.iter().take(4096).filter(|b| **b == 0).count() > 0;
    if !textual || binary {
        return Err(format!(
            "WebFetch reads web pages, text and PDFs; this is {} content. Download it with Bash (curl -o) if you need the file.",
            if lower_ct.is_empty() { "binary".to_string() } else { lower_ct.split(';').next().unwrap_or("").to_string() }
        ));
    }
    Ok((None, text, None))
}

async fn fetch_page(
    ctx: &ToolContext,
    client: &reqwest::Client,
    target: &str,
    cached: Option<PageEntry>,
    headers: Vec<(String, String)>,
    raw: bool,
    cfg: &ResearchConfig,
) -> Fetched {
    let mut request = client.get(target);
    for (name, value) in &headers {
        request = request.header(name.as_str(), value.as_str());
    }
    let response = match request.send().await {
        Ok(r) => r,
        Err(err) => {
            citations::record_failure(&ctx.session_id, target, None, "WebFetch");
            if err.is_timeout() {
                return Fetched::Error(format!("WebFetch timed out fetching {target}. The site may be slow or down; retry once or use another source."));
            }
            return Fetched::Error(format!("WebFetch could not fetch {target}: {err}"));
        }
    };
    let status = response.status();
    let final_url = response.url().to_string();
    let now = chrono::Utc::now();
    if status == reqwest::StatusCode::NOT_MODIFIED {
        if let Some(entry) = cached {
            let etag = header_value(&response, reqwest::header::ETAG);
            let lm = header_value(&response, reqwest::header::LAST_MODIFIED);
            let entry = cache::revalidated(entry, now, etag, lm);
            let _ = cache::save_page(&cache::cache_root(&ctx.cwd, &ctx.session_dir), &entry);
            let label = format!("cache, revalidated (304 Not Modified; first fetched {})", research::age_label(&entry.fetched_at, now));
            return Fetched::Entry(entry, label);
        }
    }
    if status.is_redirection() {
        let location = header_value(&response, reqwest::header::LOCATION).unwrap_or_default();
        let to = reqwest::Url::parse(&final_url).ok().and_then(|base| base.join(&location).ok()).map(|u| u.to_string()).unwrap_or(location);
        return Fetched::Message(format!(
            "URL: {final_url}\nRedirect: HTTP {} to a different host\n\n{final_url} redirects to {to}. WebFetch that URL to read it.",
            status.as_u16()
        ));
    }
    if !status.is_success() {
        let code = status.as_u16();
        citations::record_failure(&ctx.session_id, target, Some(code), "WebFetch");
        let cache_root = cache::cache_root(&ctx.cwd, &ctx.session_dir);
        let close = citations::FetchView::for_session(&ctx.session_id, &cache_root).close_link(&final_url);
        let site = if matches!(code, 404 | 410) && close.is_none() {
            let error_page = read_limited(response, 512 * 1024).await.map(|(b, _)| String::from_utf8_lossy(&b).to_string()).unwrap_or_default();
            nearby_links(client, &final_url, error_page).await
        } else {
            Vec::new()
        };
        citations::record_seen(&ctx.session_id, site.iter().map(String::as_str));
        return Fetched::Error(not_found_message(code, &final_url, close, &site));
    }
    let content_type = header_value(&response, reqwest::header::CONTENT_TYPE).unwrap_or_default();
    let etag = header_value(&response, reqwest::header::ETAG);
    let last_modified = header_value(&response, reqwest::header::LAST_MODIFIED);
    let (bytes, truncated) = match read_limited(response, MAX_BODY).await {
        Ok(b) => b,
        Err(e) => return Fetched::Error(e),
    };
    let (title, mut text, full_text) = match page_text(&content_type, &bytes, &final_url, raw) {
        Ok(t) => t,
        Err(e) => return Fetched::Error(e),
    };
    if truncated {
        text.push_str(&format!("\n\n[Download stopped at {} MB.]", MAX_BODY / (1024 * 1024)));
    }
    let entry = PageEntry {
        schema: cache::SCHEMA,
        kind: "page".into(),
        url: research::normalize_url(target),
        final_url: final_url.clone(),
        fetched_at: now.to_rfc3339(),
        validated_at: now.to_rfc3339(),
        ttl_secs: cfg.page_ttl_secs,
        etag,
        last_modified,
        content_type,
        title,
        text,
        full_text,
        session: research::session_root(&ctx.session_id).to_string(),
    };
    let _ = cache::save_page(&cache::cache_root(&ctx.cwd, &ctx.session_dir), &entry);
    Fetched::Entry(entry, format!("network (HTTP {})", status.as_u16()))
}

/// What WebFetch shows of a page's text: the whole page when small; a slice
/// for an offset; else the outline plus the best sections for the prompt
/// (or the start of the page). Always ends with a footer saying what was
/// shown and how to get more.
pub fn present_page(text: &str, prompt: &str, offset: Option<usize>, limit: Option<usize>) -> String {
    let total = text.chars().count();
    let total_label = research::group_digits(total);
    let headings = chunks::headings_from_markdown(text);
    if offset.is_some() || limit.is_some() {
        let start = offset.unwrap_or(0).min(total);
        let len = limit.unwrap_or(READ_WINDOW).clamp(200, MAX_READ);
        let end = (start + len).min(total);
        let body = chunks::slice_chars(text, start, end - start);
        let footer = if end >= total {
            format!("[Showed chars {}–{} of {total_label}: the end of the page.]", research::group_digits(start), research::group_digits(end))
        } else {
            format!(
                "[Showed chars {}–{} of {total_label}. Continue with offset={end}.]",
                research::group_digits(start),
                research::group_digits(end)
            )
        };
        return format!("{body}\n\n{footer}");
    }
    if total <= WHOLE_PAGE {
        return text.to_string();
    }
    let outline = chunks::outline(&headings, 40);
    let outline_block = if outline.is_empty() { String::new() } else { format!("Outline (offsets are char positions):\n{outline}\n") };
    if !prompt.trim().is_empty() {
        let all = chunks::chunk_text(text, &headings, CHUNK_TARGET);
        let best = chunks::best_chunks(&all, prompt, CHUNK_BUDGET);
        if !best.is_empty() {
            let shown: usize = best.iter().map(|c| c.end - c.start).sum();
            let mut out = outline_block;
            out.push_str(&format!("Sections that best match the prompt ({} of {}):\n\n", best.len(), all.len()));
            for c in &best {
                let under = c.heading.as_deref().map(|h| format!(" · under \"{h}\"")).unwrap_or_default();
                out.push_str(&format!("[chars {}–{}{under}]\n{}\n\n", c.start, c.end, c.text.trim()));
            }
            out.push_str(&format!(
                "[Large page: {total_label} chars. Showed the outline and {} best-matching sections ({} chars). Read any part with offset=<char position> (from the outline or a section range) and optional limit (up to {MAX_READ}); a different prompt picks other sections.]",
                best.len(),
                research::group_digits(shown)
            ));
            return out;
        }
    }
    let body = chunks::slice_chars(text, 0, READ_WINDOW);
    let mut out = outline_block;
    out.push_str(&body);
    out.push_str(&format!(
        "\n\n[Showed chars 0–{} of {total_label}. Continue with offset={READ_WINDOW}, or give a prompt to get the sections that best match it.]",
        research::group_digits(READ_WINDOW)
    ));
    out
}

fn llms_probes() -> &'static Mutex<HashMap<String, Option<String>>> {
    static PROBES: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    PROBES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Probe a documentation site's `llms.txt` (each candidate once per process).
async fn llms_note(client: &reqwest::Client, url: &str, prompt: &str) -> Option<String> {
    for llms_url in registry::llms_txt_candidates(url) {
        let known = llms_probes().lock().unwrap_or_else(|p| p.into_inner()).get(&llms_url).cloned();
        let body = match known {
            Some(body) => body,
            None => {
                let body = match client.get(&llms_url).timeout(Duration::from_secs(6)).send().await {
                    Ok(r) if r.status().is_success() => {
                        let ct = header_value(&r, reqwest::header::CONTENT_TYPE).unwrap_or_default();
                        r.text().await.ok().filter(|b| registry::looks_like_llms_txt(&ct, b))
                    }
                    _ => None,
                };
                llms_probes().lock().unwrap_or_else(|p| p.into_inner()).insert(llms_url.clone(), body.clone());
                body
            }
        };
        if let Some(body) = body {
            return Some(registry::llms_note(&llms_url, &body, prompt));
        }
    }
    None
}

pub fn web_fetch<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(async move {
        let mut found = web_fetch_unboxed(ctx, input).await;
        let url = input.get("url").and_then(Value::as_str).map(str::trim).unwrap_or("");
        let is_picture = found.is_error && found.output.contains(" is image/");
        if !is_picture && input.get("pictures").and_then(Value::as_bool) != Some(true) {
            return found;
        }
        let query = input.get("prompt").and_then(Value::as_str).filter(|p| !p.trim().is_empty()).map(str::to_string).unwrap_or_else(|| crate::research::pictures::file_name(url));
        let seen = super::pictures::gather(ctx, &query, &[url.to_string()]).await;
        // A page that refuses to be read can still have answered with its pictures.
        if found.is_error {
            return seen;
        }
        found.output = format!("{}\n\n{}", found.output.trim_end(), seen.output);
        found.image = seen.image;
        found
    })
}

async fn web_fetch_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(url) = input.get("url").and_then(|v| v.as_str()).map(str::trim) else {
        return ToolOutcome::err("WebFetch requires 'url'.");
    };
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return ToolOutcome::err("WebFetch only supports http:// and https:// URLs.");
    }
    let prompt = input.get("prompt").or_else(|| input.get("query")).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let offset = input.get("offset").and_then(|v| v.as_u64()).map(|v| v as usize);
    let limit = input.get("limit").and_then(|v| v.as_u64()).map(|v| v as usize);
    let raw = input.get("raw").and_then(|v| v.as_bool()).unwrap_or(false);
    let refresh = input.get("refresh").and_then(|v| v.as_bool()).unwrap_or(false);
    let cache_root = cache::cache_root(&ctx.cwd, &ctx.session_dir);

    if let Some(quote) = input.get("quote").and_then(|v| v.as_str()) {
        let (_, message) = citations::verify_one(url, quote, &ctx.session_id, &cache_root);
        return ToolOutcome::ok(message);
    }
    if let Err(refused) = crate::security::egress::check_literal(url) {
        return ToolOutcome::err(refused);
    }
    let client = match fetch_client() {
        Ok(c) => c,
        Err(e) => return ToolOutcome::err(e),
    };
    // crates.io pages are a JavaScript app: answer from its registry API.
    if let Some(name) = registry::crates_page_name(url) {
        let package = registry::PackageQuery { eco: registry::Ecosystem::Crates, name: name.clone() };
        let deps = registry::locked_deps(&ctx.cwd);
        if let Some(block) = lookup_package(&client, Some(package), &deps).await {
            return ToolOutcome::ok(format!(
                "URL: {url}\nContent-Type: application/json\nTitle: {name} on crates.io\nFetched: crates.io registry API (the page itself needs JavaScript)\n\n{block}\n\nFor the API docs, WebFetch https://docs.rs/{name}/latest/{name}/"
            ));
        }
    }
    let (target, rewrite_note) = match rewrite_url(url) {
        Some((to, note)) => (to, Some(note)),
        None => (url.to_string(), None),
    };
    let cfg = ResearchConfig::load();
    let cached = cache::load_page(&cache_root, &target);
    let now = chrono::Utc::now();
    let needs_full = raw && cached.as_ref().map(|c| c.full_text.is_none()).unwrap_or(false);
    let decision = if needs_full { PageDecision::Fetch } else { cache::page_decision(cached.as_ref(), now, refresh) };
    let fetched = match decision {
        PageDecision::UseCached => {
            let entry = cached.expect("UseCached implies an entry");
            let label = format!("cache, fetched {}", research::age_label(&entry.fetched_at, now));
            Fetched::Entry(entry, label)
        }
        PageDecision::Revalidate(headers) => fetch_page(ctx, &client, &target, cached, headers, raw, &cfg).await,
        PageDecision::Fetch => fetch_page(ctx, &client, &target, None, Vec::new(), raw, &cfg).await,
    };
    let (entry, source) = match fetched {
        Fetched::Entry(entry, source) => (entry, source),
        Fetched::Message(text) => return ToolOutcome::ok(text),
        Fetched::Error(text) => return ToolOutcome::err(text),
    };
    citations::record_fetch(&ctx.session_id, url, &entry.final_url, &entry.url);
    let text = if raw { entry.full_text.clone().unwrap_or_else(|| entry.text.clone()) } else { entry.text.clone() };
    let mut out = format!("URL: {}\nContent-Type: {}\n", entry.final_url, entry.content_type);
    if let Some(title) = &entry.title {
        out.push_str(&format!("Title: {title}\n"));
    }
    out.push_str(&format!("Fetched: {source}\n"));
    if let Some(note) = rewrite_note {
        out.push_str(&format!("Rewritten: {note}\n"));
    }
    if !raw && entry.content_type.contains("html") {
        out.push_str("Extraction: main content only (raw=true for the whole page text)\n");
    }
    if !prompt.is_empty() {
        out.push_str(&format!("Prompt: {}\n", research::shorten(&prompt, 200)));
    }
    out.push('\n');
    out.push_str(&present_page(&text, &prompt, offset, limit));
    if entry.content_type.contains("html") && offset.is_none() {
        if let Some(note) = llms_note(&client, &entry.final_url, &prompt).await {
            out.push_str("\n\n");
            out.push_str(&note);
        }
    }
    ToolOutcome::ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_404_names_the_close_link_a_fetched_page_has() {
        let mut view = citations::FetchView::default();
        view.add_doc("https://blog.example.org/feed.xml", "Bash (curl)", "<link href=\"https://blog.example.org/2026/11/12/Release-1.100.0/\"/><link href=\"/2026/10/01/Release-1.99.0/\"/>");
        let wrong = "https://blog.example.org/2026-11-12/Release-1.100.0/";
        let message = not_found_message(404, wrong, view.close_link(wrong), &[]);
        assert_eq!(message, format!("WebFetch got HTTP 404 for {wrong}. A page fetched earlier this session links to https://blog.example.org/2026/11/12/Release-1.100.0/; that is probably the page meant."));
        let other = "https://blog.example.org/about/team";
        assert!(not_found_message(404, other, view.close_link(other), &[]).ends_with("WebSearch for the page instead of guessing URLs."));
        assert!(!not_found_message(500, wrong, view.close_link(wrong), &["https://blog.example.org/x".into()]).contains("links to"), "only for missing pages");
        let message = not_found_message(404, other, None, &["https://blog.example.org/team".into()]);
        assert!(message.contains("\n- https://blog.example.org/team\n") && message.contains("WebSearch"), "{message}");
        assert_eq!(parent_urls("https://a.example/b/c/d/e.html?q=1#x"), vec!["https://a.example/b/c/d/", "https://a.example/b/c/", "https://a.example/"]);
        assert_eq!(parent_urls("https://a.example/b"), vec!["https://a.example/"]);
        assert!(parent_urls("https://a.example/").is_empty());
    }

    #[test]
    fn github_blob_urls_become_raw() {
        assert_eq!(
            rewrite_url("https://github.com/tokio-rs/tokio/blob/master/tokio/src/lib.rs"),
            Some(("https://raw.githubusercontent.com/tokio-rs/tokio/master/tokio/src/lib.rs".to_string(), "GitHub file page rewritten to the raw file"))
        );
        assert_eq!(rewrite_url("https://github.com/tokio-rs/tokio"), None);
        assert_eq!(rewrite_url("https://github.com/tokio-rs/tokio/tree/master/tokio"), None);
    }

    fn big_page() -> String {
        let mut text = String::from("# Guide\n\n");
        for i in 0..40 {
            text.push_str(&format!("## Section {i}\n\n"));
            let topic = if i == 27 { "Retries use exponential backoff with jitter for idempotent requests." } else { "General filler text about unrelated configuration details." };
            for _ in 0..12 {
                text.push_str(topic);
                text.push(' ');
            }
            text.push_str("\n\n");
        }
        text
    }

    #[test]
    fn small_pages_are_whole_and_large_pages_get_outline_and_best_chunks() {
        assert_eq!(present_page("short page", "anything", None, None), "short page");
        let text = big_page();
        let total = text.chars().count();
        assert!(total > WHOLE_PAGE);
        let view = present_page(&text, "how are retries backed off", None, None);
        assert!(view.starts_with("Outline (offsets are char positions):\n- Guide (offset 0)\n"), "{}", &view[..200]);
        assert!(view.contains("under \"Section 27\""), "best section picked");
        assert!(view.contains("exponential backoff"));
        assert!(!view.contains("under \"Section 3\""));
        assert!(view.trim_end().ends_with("a different prompt picks other sections.]"));
        // Offsets in the view address the original text.
        let range = view.split("[chars ").nth(1).unwrap().split(' ').next().unwrap();
        let (start, end) = range.split_once('–').unwrap();
        let (start, end): (usize, usize) = (start.parse().unwrap(), end.trim_end_matches(']').parse().unwrap());
        assert!(chunks::slice_chars(&text, start, end - start).contains("exponential backoff"));

        let no_prompt = present_page(&text, "", None, None);
        assert!(no_prompt.ends_with(&format!("Continue with offset={READ_WINDOW}, or give a prompt to get the sections that best match it.]")));
        let slice = present_page(&text, "", Some(100), Some(300));
        assert!(slice.ends_with(&format!("[Showed chars 100–400 of {}. Continue with offset=400.]", research::group_digits(total))));
        let tail = present_page(&text, "", Some(total - 50), None);
        assert!(tail.ends_with("the end of the page.]"));
    }

    #[test]
    fn engines_that_never_answered_say_nothing_about_the_query() {
        let report = |answered| crate::research::chain::Report { answered, problems: vec!["exa failed (timed out)".into(), "firecrawl blocked (free allowance used up for now)".into()], ..Default::default() };
        let silent = nothing_found(&report(0));
        assert!(silent.contains("says nothing about the query") && silent.contains("exa failed (timed out)") && !silent.contains("broader terms"), "{silent}");
        assert!(nothing_found(&report(1)).contains("broader terms"));
    }

    #[test]
    fn a_sparse_page_built_by_scripts_says_what_is_missing() {
        let text = |html: &str, raw: bool| {
            let (_, text, full) = page_text("text/html", html.as_bytes(), "https://a.example/", raw).unwrap();
            full.unwrap_or(text)
        };
        let scripted = "<html><body><p>For use in examples.</p><script src=/s.js></script></body></html>";
        assert!(text(scripted, false).ends_with(SCRIPTED_NOTE) && text(scripted, true).ends_with(SCRIPTED_NOTE));
        let data = "<html><body><p>Short.</p><script type=\"application/ld+json\">{}</script></body></html>";
        assert!(!text(data, false).contains("runs scripts"), "data is not a program");
        let long = format!("<html><body><p>{}</p><script src=/s.js></script></body></html>", "Plenty to read here. ".repeat(80));
        assert!(!text(&long, false).contains("runs scripts"));
    }

    #[test]
    fn page_text_handles_html_text_pdf_and_binary() {
        let (title, text, full) = page_text("text/html; charset=utf-8", b"<html><head><title>T</title></head><body><nav>menu</nav><main><h1>Doc</h1><p>Body text that matters a lot for this page.</p></main></body></html>", "https://x.example/", true).unwrap();
        assert_eq!(title.as_deref(), Some("T"));
        assert!(text.contains("Body text") && !text.contains("menu"));
        assert!(full.unwrap().contains("menu"));
        let (_, text, _) = page_text("text/markdown", b"# Readme\n\nplain", "https://x.example/README.md", false).unwrap();
        assert_eq!(text, "# Readme\n\nplain");
        let err = page_text("image/png", b"\x89PNG\r\n\x1a\n\0\0", "https://x.example/a.png", false).unwrap_err();
        assert!(err.contains("image/png"), "{err}");
        let err = page_text("application/pdf", b"%PDF-1.4\n%%EOF", "https://arxiv.org/pdf/2502.05167", false).unwrap_err();
        assert!(err.contains("/abs/"), "{err}");
    }

    #[test]
    fn search_output_keeps_the_renderer_format() {
        let results = vec![Ranked {
            title: "select in tokio".into(),
            url: "https://docs.rs/tokio/latest/tokio/macro.select.html".into(),
            snippet: "Waits on multiple branches.".into(),
            date: Some("2026-12-22".into()),
            backends: vec!["bing".into(), "marginalia".into()],
            score: 0.2,
        }];
        let out = format_search_output("tokio select", &results, "bing (8), marginalia (6) · duckduckgo blocked (CAPTCHA page)", Some("Package (crates.io): tokio 1.55.0"), None, 3);
        assert!(out.starts_with("Search results for: tokio select\nSources: bing (8), marginalia (6)"));
        assert!(out.contains("\n\nPackage (crates.io): tokio 1.55.0\n\n1. select in tokio\n   https://docs.rs/tokio/latest/tokio/macro.select.html\n   Waits on multiple branches.\n   via bing+marginalia · 2026-12-22"));
        assert!(out.ends_with("(3 lower-ranked results not shown; narrow the query or use allowed_domains to see others.)"));
        let noted = with_note(&out, "NOTE");
        assert!(noted.starts_with("Search results for: tokio select\nNOTE\nSources:"));
    }

    #[test]
    fn near_identical_queries_in_a_session_are_deduplicated() {
        let now = Instant::now();
        remember_search("dedupe-root", "tokio select macro example", "Search results for: x\n\n1. A\n   https://a.example");
        let (earlier, output) = recent_duplicate("dedupe-root", "Tokio select! macro example", now).unwrap();
        assert_eq!(earlier, "tokio select macro example");
        assert!(output.contains("https://a.example"));
        assert!(recent_duplicate("dedupe-root", "python asyncio gather", now).is_none());
        assert!(recent_duplicate("other-root", "tokio select macro example", now).is_none(), "per session");
    }

    #[test]
    fn a_path_is_no_web_search() {
        for path in ["/home/user/images/2026-12-25", "~/notes.txt", "./src/main.rs", "C:\\Users\\ann\\a.txt", "\"/srv/www/index.html\""] {
            assert!(is_path(path), "{path}");
        }
        for search in ["rust borrow checker", "/r/rust", "/etc/fstab options explained", "and/or", "tokio::select!", "https://docs.rs/tokio"] {
            assert!(!is_path(search), "{search}");
        }
    }
}
