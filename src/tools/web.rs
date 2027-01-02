//! WebFetch and WebSearch tools: the network side and the text the model
//! sees. Parsing, ranking, extraction, caching and citation logic live in
//! `crate::research` and are tested there without a network.

use super::{ToolContext, ToolOutcome};
use crate::live::web::{self as shown_live, Web};
use crate::research::backends::{self, BackendKind, Method, Outcome};
use crate::research::chain::{self, Pace, Report};
use crate::research::cache::{self, PageDecision, PageEntry, SearchEntry};
use crate::research::rank::{self, Ranked};
use crate::research::{self, chunks, citations, html, lookup, pdf, registry, sites, ResearchConfig, SearchQuery};
use futures_util::future::BoxFuture;
use serde_json::Value;
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

const SEARCH_LIMIT: usize = 8;
/// How long one way of searching is alone before the other is asked too.
const HEAD_START: Duration = Duration::from_secs(2);
/// The longest any search may take: all its parts end by themselves before.
const WHOLE_SEARCH: Duration = Duration::from_secs(90);
/// Pages up to this many chars are returned whole.
const WHOLE_PAGE: usize = 16_000;
/// Default length of one read (offset / no prompt).
const READ_WINDOW: usize = 12_000;
const MAX_READ: usize = 40_000;
/// Chars of best-matching sections shown for a prompt on a large page.
const CHUNK_BUDGET: usize = 12_000;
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
    // A place is the last resort: the same patience a page gets.
    let (connect, whole) = if kind.is_some_and(|k| backends::PLACES.contains(&k)) { (15, 30) } else { (8, 12) };
    let mut builder = reqwest::Client::builder().connect_timeout(Duration::from_secs(connect)).timeout(Duration::from_secs(whole)).user_agent(meccha_ua());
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
pub(crate) fn fetch_client() -> Result<reqwest::Client, String> {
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
fn nothing_found(report: &Report) -> String {
    let tried = if report.problems.is_empty() { String::new() } else { format!(" ({})", grouped(&report.problems)) };
    if report.answered == 0 {
        return format!("WebSearch was refused, not empty: the search engines did not answer or turned the request away, and the places with a search of their own had nothing for these words{tried}. This says nothing about the query. If most of them timed out, it is the connection: the same search again is worth it. {PAUSED}");
    }
    format!("WebSearch found no results{tried}.")
}

/// Whether the engines spoke about the query: when most of them refused or
/// kept silent, one small index without a match did not.
fn engines_spoke(report: &Report) -> bool {
    let silent = report.problems.iter().filter(|p| [" blocked (", " skipped (", " failed (", " slow,"].iter().any(|s| p.contains(s))).count();
    report.good > 0 || report.answered > silent
}

/// `exa skipped (x)`, `mwmbl skipped (x)` → `exa, mwmbl skipped (x)`.
fn grouped(problems: &[String]) -> String {
    let mut groups: Vec<(&str, Vec<&str>)> = Vec::new();
    for problem in problems {
        let (name, state) = problem.split_once(' ').unwrap_or((problem, ""));
        match groups.iter_mut().find(|(s, _)| *s == state) {
            Some((_, names)) => names.push(name),
            None => groups.push((state, vec![name])),
        }
    }
    groups.iter().map(|(state, names)| format!("{} {state}", names.join(", ")).trim_end().to_string()).collect::<Vec<_>>().join("; ")
}

/// Goes with every search the engines did not answer.
const PAUSED: &str = "The engines are asked again by themselves once their pause is over.";

/// The line that tells what a search without its engines stands on.
fn without_engines(engines: &Report) -> String {
    let why = if engines.problems.is_empty() { "none is set up".to_string() } else { grouped(&engines.problems) };
    format!("No search page or engine answered just now ({why}). These come from places with a search of their own, and from pages opened here before. {PAUSED}")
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
    let Some(wait) = backends::with_health(|h| h.reserve(kind, SystemTime::now(), interval)) else {
        return Outcome::Failed("busy with other searches".into());
    };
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
    backends::with_health(|h| h.record(kind, &outcome, retry_after, SystemTime::now(), backends::random_jitter()));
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
            (backends::classify(kind, status, &body), retry_after.or_else(|| backends::asked_rest(kind, &body)))
        }
    }
}

async fn run_chain(cfg: &ResearchConfig, search: &SearchQuery) -> Report {
    let mut kinds = backends::chain(cfg, backends::looks_paper_query(&search.text));
    let health = backends::with_health(|h| h.clone());
    if cfg.backends.is_none() {
        kinds = health.spread(kinds, SystemTime::now());
    }
    chain::run(&kinds, search, &health, Pace::default(), |kind| query_backend(kind, search, cfg)).await
}

/// The search pages and the services, one a moment before the other. The
/// first with something usable is the answer, and begins the next time: where
/// the pages turn programs away, each search would wait for them in vain.
async fn first_usable(cfg: &ResearchConfig, search: &SearchQuery, so_far: &SoFar) -> Report {
    if cfg.backends.is_some() || !lookup::possible() {
        return run_chain(cfg, search).await;
    }
    static PAGES_LEAD: AtomicBool = AtomicBool::new(true);
    let pages = async {
        let answer = lookup::look(search).await;
        let report = Report { answered: answer.used.len(), good: answer.good, lists: answer.lists, used: answer.used, problems: answer.problems };
        keep(so_far, &report);
        report
    };
    let services = async {
        let report = run_chain(cfg, search).await;
        keep(so_far, &report);
        report
    };
    let lead = PAGES_LEAD.load(Ordering::Relaxed);
    let (report, led) = if lead { in_turn(pages, services, HEAD_START).await } else { in_turn(services, pages, HEAD_START).await };
    if report.good > 0 {
        PAGES_LEAD.store(led == lead, Ordering::Relaxed);
    }
    report
}

/// `first`, and `second` beside it once the first has found nothing or is
/// silent for `head`; and whether the answer is the first one's.
async fn in_turn(first: impl Future<Output = Report>, second: impl Future<Output = Report>, head: Duration) -> (Report, bool) {
    let failed = tokio::sync::Notify::new();
    let first = async {
        let report = first.await;
        if report.good == 0 {
            failed.notify_one();
        }
        report
    };
    let second = async {
        let _ = tokio::time::timeout(head, failed.notified()).await;
        second.await
    };
    tokio::pin!(first, second);
    let (first, second) = tokio::select! {
        biased;
        report = &mut first => if report.good > 0 { return (report, true) } else { (report, second.await) },
        report = &mut second => if report.good > 0 { return (report, false) } else { (first.await, report) },
    };
    let led = first.good > 0;
    (both(first, second), led)
}

/// The keyless services that answer best, when all of them have asked for a
/// pause: why each is not asked.
fn services_resting(cfg: &ResearchConfig) -> Option<Vec<String>> {
    if cfg.backends.is_some() || cfg.searxng_url.is_some() || cfg.brave_key.is_some() || cfg.tavily_key.is_some() || cfg.exa_key.is_some() {
        return None;
    }
    let now = SystemTime::now();
    backends::with_health(|h| {
        [BackendKind::Exa, BackendKind::Parallel, BackendKind::Firecrawl].iter()
            .map(|k| h.available(*k, now).err().filter(|_| !h.only_soft(*k)).map(|(left, why)| format!("{} skipped ({why}; retry in {})", k.name(), backends::short_duration(left))))
            .collect()
    })
}

/// What the parts of a search have found so far, for the case that another
/// part hangs.
type SoFar = std::sync::Arc<Mutex<Vec<Report>>>;

fn keep(so_far: &SoFar, report: &Report) {
    so_far.lock().unwrap_or_else(|p| p.into_inner()).push(report.clone());
}

/// Two reports as one: what missed the point goes when the other did not.
fn both(mut first: Report, mut second: Report) -> Report {
    if first.good > 0 && second.good == 0 {
        second.lists.clear();
    } else if second.good > 0 && first.good == 0 {
        first.lists.clear();
    }
    first.lists.append(&mut second.lists);
    first.used.append(&mut second.used);
    first.problems.append(&mut second.problems);
    Report { good: first.good + second.good, answered: first.answered + second.answered, ..first }
}

/// Ask the places with a search of their own, the asked sites through what
/// they publish about themselves, and what was opened here before.
async fn run_places(ctx: &ToolContext, cfg: &ResearchConfig, search: &SearchQuery, cache_root: &std::path::Path) -> Report {
    let (mut places, others) = backends::places_for(search);
    // Stack Exchange has no search over all its sites: when none is named,
    // the model says which ones fit.
    let ask_which = search.allowed.is_empty() && places.contains(&BackendKind::StackExchange);
    let mut by_subject = Vec::new();
    if ask_which {
        by_subject.extend(places.iter().copied().filter(|p| backends::BY_SUBJECT.contains(p)));
        places.retain(|p| *p != BackendKind::StackExchange && !by_subject.contains(p));
    }
    let ask_exchange = async {
        if !ask_which {
            return (Vec::new(), Vec::new());
        }
        let (sites, subject) = fitting_places(ctx, &search.text).await;
        let subject = SearchQuery { text: subject.unwrap_or_else(|| search.text.clone()), ..search.clone() };
        let at_sites = sites.into_iter().map(|site| (BackendKind::StackExchange, site.clone(), SearchQuery { allowed: vec![site], ..search.clone() }));
        let ask = at_sites.chain(by_subject.iter().map(|p| (*p, p.name().to_string(), subject.clone()))).map(|(kind, name, there)| async move {
            let outcome = match backends::with_health(|h| h.available(kind, SystemTime::now())) {
                Err((left, why)) if !backends::with_health(|h| h.only_soft(kind)) => Outcome::Blocked(format!("{why}; retry in {}", backends::short_duration(left))),
                _ => query_backend(kind, &there, cfg).await,
            };
            (name, outcome)
        });
        (futures_util::future::join_all(ask).await, rank::content_terms(&subject.text))
    };
    let health = backends::with_health(|h| h.clone());
    let pace = Pace::last_resort(places.len());
    let client = fetch_client().ok();
    let open = |url: String| -> BoxFuture<'_, Option<sites::Page>> { Box::pin(open_page(ctx, client.as_ref(), url)) };
    let ask_sites = futures_util::future::join_all(others.iter().take(3).map(|host| async {
        tokio::time::timeout(Duration::from_secs(20), sites::search(host, &search.text, &open)).await.unwrap_or_default()
    }));
    let ask_places = async {
        let began = Instant::now();
        let first = chain::run(&places, search, &health, pace, |kind| query_backend(kind, search, cfg)).await;
        // All gone at once and quickly is the connection of this moment.
        if first.answered > 0 || places.is_empty() || began.elapsed() > Duration::from_secs(10) {
            return first;
        }
        let health = backends::with_health(|h| h.clone());
        chain::run(&places, search, &health, pace, |kind| query_backend(kind, search, cfg)).await
    };
    // Good answers do not wait long for the last site; no answer does.
    let rest = async { tokio::join!(ask_places, ask_sites) };
    tokio::pin!(ask_exchange, rest);
    let (mut report, found, exchange) = tokio::select! {
        exchange = &mut ask_exchange => {
            let (report, found) = rest.await;
            (report, found, exchange)
        }
        (report, found) = &mut rest => {
            let left = Duration::from_secs(if report.good > 0 { 12 } else { 30 });
            let exchange = tokio::time::timeout(left, &mut ask_exchange).await.unwrap_or_default();
            (report, found, exchange)
        }
    };
    let (exchange, subject) = exchange;
    for (site, outcome) in exchange {
        match outcome {
            Outcome::Results(hits) => {
                report.answered += 1;
                report.used.push(format!("{site} ({})", hits.len()));
                report.lists.push(hits);
            }
            Outcome::Empty => report.answered += 1,
            Outcome::Blocked(why) | Outcome::Failed(why) => report.problems.push(format!("{site} failed ({why})")),
        }
    }
    for (host, hits) in others.iter().zip(found) {
        if hits.is_empty() {
            report.problems.push(format!("{host} has no index that fits"));
        } else {
            report.used.push(format!("{host} ({})", hits.len()));
            report.lists.push(hits);
        }
    }
    let terms = rank::content_terms(&search.text);
    let known: Vec<rank::SearchHit> = cache::known_pages(cache_root, &terms)
        .into_iter()
        .filter(|e| search.admits(&e.final_url))
        .map(|e| rank::SearchHit { title: e.title.unwrap_or_else(|| e.final_url.clone()), url: e.final_url, snippet: rank::best_passage(&e.text, &terms, 1_000), date: None, backend: "opened before".into(), position: 1 })
        // A long page has most words somewhere: one place must have them.
        .filter(|h| rank::coverage(&h.snippet.to_lowercase(), &terms) > 0.6)
        .collect();
    if !known.is_empty() {
        report.used.push(format!("opened before ({})", known.len()));
        report.lists.push(known);
    }
    if by_fit(&mut report.lists, &search.text, &subject) {
        report.good = report.good.max(1);
    }
    report
}

/// The searches of the places take any of the words, and the first of one
/// may be worth less than the last of another. So each result is judged by
/// itself, and how well it fits is its position; when something fits, what
/// does not comes last.
fn by_fit(lists: &mut [Vec<rank::SearchHit>], query: &str, subject: &[String]) -> bool {
    let terms = rank::content_terms(query);
    // A title may be only a name, so the text counts as much: a quarter is
    // half the words in it and none in the title. Or the query names what
    // it is about, or it has the whole subject of a long query.
    let fits = |h: &rank::SearchHit| rank::fit(h, &terms) > 0.25 || rank::is_named_in(&h.title, query) || subject.len() > 1 && rank::fit(h, subject) >= 0.5;
    let any = lists.iter().flatten().any(fits);
    for list in lists {
        for h in list.iter_mut() {
            h.position = if any && !fits(h) { rank::LAST } else { 1 + ((1.0 - rank::fit(h, &terms)) * 40.0) as usize };
        }
    }
    any
}

/// The Stack Exchange sites whose people would know, best first, and the
/// subject of the search in a few words.
async fn fitting_places(ctx: &ToolContext, query: &str) -> (Vec<String>, Option<String>) {
    const ASK: &str = "Stack Exchange has a site for many subjects, such as physics.stackexchange.com, law.stackexchange.com or stackoverflow.com. Name up to three on which people who know would have answered the search you are given, best first. Answer with their host names only, separated by commas. On a second line write the subject of the search in two or three plain words, those that the title of a project, a video or a page about it would have.";
    // Where the server does one thing at a time, the question would stand
    // before the work, and the search waits for it.
    if !ctx.runtime.provider.at_once(&ctx.runtime.model) {
        return (sites_by_word(query), None);
    }
    let request = crate::provider::ChatRequest::new(&ctx.runtime.model, ASK, vec![crate::provider::Message::user_blocks(vec![crate::provider::Block::Text { text: format!("The search: {query}") }])], Vec::new(), 1_500);
    let said = match tokio::time::timeout(Duration::from_secs(9), ctx.runtime.provider.complete(&request)).await {
        Ok(Ok(reply)) => reply.text(),
        _ => String::new(),
    };
    let said = said.rsplit_once("</think>").map_or(said.as_str(), |(_, r)| r);
    (named_sites(said), named_subject(said))
}

/// Sites that carry the name of their subject, and other words for it.
const BY_WORD: &[(&str, &[&str])] = &[
    ("physics", &["quantum", "relativity", "thermodynamics", "optics"]), ("math", &["theorem", "algebra", "integral", "geometry"]), ("chemistry", &["chemical", "molecule", "reaction"]),
    ("biology", &["cell", "species", "protein", "gene"]), ("medicalsciences", &["disease", "symptom", "vaccine", "medicine", "health"]), ("law", &["legal", "lawsuit", "copyright", "regulation"]),
    ("cooking", &["recipe", "baking", "food", "dough"]), ("gardening", &["plant", "soil", "garden"]), ("history", &["century", "war", "historical"]), ("music", &["chord", "guitar", "piano", "melody"]),
    ("photo", &["camera", "lens", "photography"]), ("travel", &["visa", "airport", "flight"]), ("diy", &["plumbing", "drywall", "wall", "roof"]), ("electronics", &["circuit", "voltage", "resistor", "transistor"]),
    ("astronomy", &["planet", "star", "telescope"]), ("economics", &["inflation", "gdp"]), ("money", &["mortgage", "tax", "pension"]), ("stats", &["statistics", "regression", "variance"]),
    ("graphicdesign", &["typography", "poster", "logo", "font"]), ("blender", &["blender"]), ("gamedev", &["sprite", "shader", "unity", "godot"]), ("tex", &["latex"]), ("unix", &["linux", "bash", "shell"]),
    ("security", &["vulnerability", "encryption", "malware"]), ("english", &["grammar", "etymology"]), ("mechanics", &["engine", "brake", "car"]), ("woodworking", &["wood", "joinery"]), ("aviation", &["aircraft", "airplane"]),
];

/// The Stack Exchange sites a search is for by its own words, those that
/// share the most first.
fn sites_by_word(query: &str) -> Vec<String> {
    let terms = rank::content_terms(query);
    let is = |word: &str| terms.iter().any(|t| t == word || t.strip_suffix('s') == Some(word));
    let mut fits: Vec<(usize, &str)> = BY_WORD.iter().map(|(site, words)| (words.iter().chain([site]).filter(|w| is(w)).count(), *site)).filter(|(n, _)| *n > 0).collect();
    fits.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
    let mut out: Vec<String> = fits.into_iter().take(2).map(|(_, site)| format!("{site}.stackexchange.com")).collect();
    out.push("stackoverflow.com".into());
    out
}

fn named_subject(said: &str) -> Option<String> {
    let line = said.lines().map(str::trim).filter(|l| !l.is_empty()).last()?;
    let line = line.rsplit_once(": ").map_or(line, |(_, l)| l).trim_matches(|c: char| !c.is_alphanumeric());
    let sites = ["stackexchange", "stackoverflow", "superuser", "serverfault", "askubuntu", "mathoverflow"];
    let fits = !line.is_empty() && line.chars().count() <= 60 && line.split_whitespace().count() <= 5 && !sites.iter().any(|s| line.to_ascii_lowercase().contains(s));
    fits.then(|| line.to_string())
}

fn named_sites(said: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in said.to_ascii_lowercase().split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))) {
        let word = word.trim_matches(['.', '-']).to_string();
        let known = BackendKind::StackExchange.sites().iter().any(|s| *s != "stackexchange.com" && *s == word) || word.strip_suffix(".stackexchange.com").is_some_and(|w| !w.is_empty() && w != "www");
        if known && !out.contains(&word) && out.len() < 3 {
            out.push(word);
        }
    }
    if out.is_empty() {
        out.push("stackoverflow.com".into());
    }
    out
}

/// A file of a site for its search, under the rules of a WebFetch of it.
async fn open_page(ctx: &ToolContext, client: Option<&reqwest::Client>, url: String) -> Option<sites::Page> {
    if !super::pictures::allowed(ctx, &url) {
        return None;
    }
    let response = client?.get(&url).send().await.ok().filter(|r| r.status().is_success())?;
    let url = response.url().to_string();
    let (bytes, cut) = read_limited(response, MAX_BODY).await.ok()?;
    (!cut).then(|| sites::Page { url, body: String::from_utf8_lossy(&bytes).into_owned() })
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
        let web = Web::search(ctx, input["query"].as_str().unwrap_or("").trim());
        let (found, engines) = shown_live::watched(web.clone(), bounded_search(ctx, input)).await;
        if let Some(web) = web {
            web.over(&found);
        }
        if input.get("pictures").and_then(Value::as_bool) != Some(true) || (found.is_error && engines) {
            return found;
        }
        let query = input["query"].as_str().unwrap_or("");
        // The pages found, in their order: the lines that are only an address.
        let mut pages: Vec<String> = if found.is_error { Vec::new() } else { found.output.lines().map(str::trim).filter(|l| l.starts_with("http") && !l.contains(' ')).map(str::to_string).collect() };
        let search = SearchQuery::parse(query, &string_list(input, "allowed_domains"), &string_list(input, "blocked_domains"));
        if !engines && search.admits("https://commons.wikimedia.org/") {
            // An open archive of pictures with a search of its own.
            pages.insert(0, backends::commons_pictures(&search));
        }
        with_pictures(ctx, found, query, &pages).await
    })
}

/// A task that ends when it is no longer awaited.
struct Ends<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for Ends<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The search as a task of its own: whatever hangs in it, this comes back
/// in time and says what was found until then.
async fn bounded_search(ctx: &ToolContext, input: &Value) -> (ToolOutcome, bool) {
    let so_far = SoFar::default();
    let (own, asked, found) = (ctx.clone(), input.clone(), so_far.clone());
    let mut task = Ends(tokio::spawn(shown_live::watched(shown_live::now(), async move { web_search_unboxed(&own, &asked, &found).await })));
    match tokio::time::timeout(WHOLE_SEARCH, &mut task.0).await {
        Ok(Ok(answer)) => answer,
        ended => {
            let why = if ended.is_ok() { "broke off" } else { "took too long and was ended" };
            let reports = std::mem::take(&mut *so_far.lock().unwrap_or_else(|p| p.into_inner()));
            (cut_short(input, why, reports), false)
        }
    }
}

fn cut_short(input: &Value, why: &str, reports: Vec<Report>) -> ToolOutcome {
    let query = input["query"].as_str().unwrap_or("").trim();
    let found = reports.into_iter().fold(Report::default(), both);
    let ranked = rank::merge_rank(&found.lists, query, &ResearchConfig::default());
    if ranked.is_empty() {
        return ToolOutcome::err(format!("The search {why} before anything was found. This says nothing about the query: the same search again is worth it. {PAUSED}"));
    }
    let shown: Vec<Ranked> = ranked.iter().take(SEARCH_LIMIT).cloned().collect();
    let output = format_search_output(query, &shown, &found.used.join(", "), None, None, ranked.len() - shown.len());
    ToolOutcome::ok(with_note(&output, &format!("The search {why}; this is what it had found by then.")))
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

/// The answer, and whether it rests on the search engines.
async fn web_search_unboxed(ctx: &ToolContext, input: &Value, so_far: &SoFar) -> (ToolOutcome, bool) {
    let Some(query) = input.get("query").and_then(|v| v.as_str()).map(str::trim).filter(|q| !q.is_empty()) else {
        return (ToolOutcome::err("WebSearch requires 'query'."), true);
    };
    if is_path(query) {
        return (ToolOutcome::err(format!("Not searched: {query} is a path, and the web does not know it. Read opens a file on this machine and Glob finds one. To learn about something of that name on the web, search for it in words.")), true);
    }
    let (allowed, blocked) = (string_list(input, "allowed_domains"), string_list(input, "blocked_domains"));
    if !allowed.is_empty() && !blocked.is_empty() {
        return (ToolOutcome::err("WebSearch: allowed_domains and blocked_domains cannot be combined; use one."), true);
    }
    let search = SearchQuery::parse(query, &allowed, &blocked);
    let full_query = search.with_sites();
    let root = research::session_root(&ctx.session_id).to_string();
    if let Some((earlier, output)) = recent_duplicate(&root, &full_query, Instant::now()) {
        return (ToolOutcome::ok(with_note(
            &output,
            &format!("Same results as the near-identical search \"{earlier}\" earlier in this session (not searched again). Change the terms substantially, or WebFetch a result to go deeper."),
        )), true);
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
        shown_live::answered(&shown);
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
        return (ToolOutcome::ok(output), true);
    }
    let client = match search_client(None) {
        Ok(c) => c,
        Err(e) => return (ToolOutcome::err(e), true),
    };
    let package = registry::detect(query, &deps);
    // The registry gets no longer than a search normally takes.
    let registry = async { tokio::time::timeout(Duration::from_secs(3), lookup_package(&client, package, &deps)).await.ok().flatten() };
    let resting = services_resting(&cfg);
    // While the good services rest, the places are asked at the same moment
    // as everything else; otherwise only when nothing else helped, for they
    // have their patience too.
    let ask = async {
        let Some(why) = resting else { return (first_usable(&cfg, &search, so_far).await, None) };
        let (others, places) = (first_usable(&cfg, &search, so_far), run_places(ctx, &cfg, &search, &cache_root));
        tokio::pin!(others, places);
        tokio::select! {
            chain = &mut others => if chain.good > 0 { (chain, None) } else { (chain, Some(places.await)) },
            found = &mut places => if found.good > 0 { (Report { problems: why, ..Default::default() }, Some(found)) } else { (others.await, Some(found)) },
        }
    };
    let ((chain, early), registry_block) = tokio::join!(ask, registry);
    let engines = engines_spoke(&chain);
    let mut chain = chain;
    let mut note = None;
    if chain.good == 0 {
        let places = match early {
            Some(found) => found,
            None => run_places(ctx, &cfg, &search, &cache_root).await,
        };
        if !engines && !places.lists.is_empty() {
            note = Some(without_engines(&chain));
            chain.problems.clear();
        }
        if places.good > 0 {
            chain.lists.clear();
        }
        chain.lists.extend(places.lists);
        chain.used.extend(places.used);
        chain.problems.extend(places.problems);
        chain.good = places.good;
    }
    let results = rank::merge_rank(&chain.lists, &search.text, &cfg);
    if results.is_empty() && registry_block.is_none() {
        return (ToolOutcome::err(nothing_found(&Report { answered: engines as usize, ..chain })), engines);
    }
    let mut sources = chain.used.join(", ");
    if !chain.problems.is_empty() {
        if !sources.is_empty() {
            sources.push_str(" · ");
        }
        sources.push_str(&grouped(&chain.problems));
    }
    let shown: Vec<Ranked> = results.iter().take(SEARCH_LIMIT).cloned().collect();
    shown_live::answered(&shown);
    citations::record_seen(&ctx.session_id, shown.iter().map(|r| r.url.as_str()));
    let mut output = format_search_output(query, &shown, &sources, registry_block.as_deref(), None, results.len().saturating_sub(SEARCH_LIMIT));
    let off_topic = chain.good == 0 && !results.is_empty();
    if off_topic {
        output = with_note(&output, "No result covers most of the query's words, so these may be off topic. Rephrase with the terms a page on the subject would use, or fewer of them, before relying on these.");
    }
    if let Some(note) = note {
        // Kept for this session only: later the engines may be back.
        let output = with_note(&output, &note);
        remember_search(&root, &full_query, &output);
        return (ToolOutcome::ok(output), false);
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
    (ToolOutcome::ok(output), true)
}

// ── WebFetch ────────────────────────────────────────────────────────────

/// Known-site rewrites: GitHub file pages to the raw file, a question to
/// where its site gives it to programs.
pub fn rewrite_url(url: &str) -> Option<(String, &'static str)> {
    if let Some(there) = research::exchange::address(url) {
        return Some((there, "the question with its answers from the site's own service for programs"));
    }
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
        401 | 403 => "The site refused automated access, and that is its decision to make: do not ask for its pages again under another client name or with another tool.",
        404 | 410 => "The page does not exist.",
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
            "WebFetch got HTTP {code} for {url}. The page does not exist. Real links on that site with the most similar names:\n- {}",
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

/// The pages of a site whose own search is open to programs that fit the name
/// of a missing one: a name written from memory is often nearly right.
async fn by_its_name(url: &str, cfg: &ResearchConfig) -> Vec<String> {
    let Some((host, name)) = reqwest::Url::parse(url).ok().and_then(|u| Some((u.host_str()?.to_string(), last_part(&u)?))) else { return Vec::new() };
    let search = SearchQuery::parse(&name.replace(['_', '-'], " "), &[host], &[]);
    let Some(place) = backends::places_for(&search).0.first().copied() else { return Vec::new() };
    if search.text.is_empty() || backends::with_health(|h| h.available(place, SystemTime::now())).is_err() {
        return Vec::new();
    }
    match tokio::time::timeout(Duration::from_secs(4), query_backend(place, &search, cfg)).await {
        Ok(Outcome::Results(hits)) => hits.into_iter().map(|h| h.url).filter(|u| search.admits(u)).take(4).collect(),
        _ => Vec::new(),
    }
}

/// The last part of an address, as it reads.
fn last_part(url: &reqwest::Url) -> Option<String> {
    url.path_segments()?.filter(|p| !p.is_empty()).last().map(backends::percent_decode)
}

/// Whether two addresses of one site are the same but for capitals, accents,
/// apostrophes and the like.
fn same_name(a: &str, b: &str) -> bool {
    let (Ok(a), Ok(b)) = (reqwest::Url::parse(a), reqwest::Url::parse(b)) else { return false };
    let letters = |u: &reqwest::Url| -> String {
        let path = rank::plain(&backends::percent_decode(u.path()));
        path.chars().filter(|c| c.is_alphanumeric() && !('\u{2b0}'..='\u{2ff}').contains(c)).collect()
    };
    let (one, other) = (letters(&a), letters(&b));
    same_site(&a, &b) && a.query().is_none() && b.query().is_none() && one.chars().count() > 3 && one == other
}

/// Whether a redirect to another host may be followed without a call of its
/// own: WebFetch of it is allowed, and it does not lead from the web into a
/// local network. Within one, both hosts must have been allowed.
async fn may_follow(ctx: &ToolContext, from: &str, to: &str) -> bool {
    use crate::security::egress;
    let (Some(from), Some(host)) = (egress::host_of(from), egress::host_of(to).filter(|_| to.starts_with("http"))) else { return false };
    if !super::pictures::allowed(ctx, to) {
        return false;
    }
    egress::resolve_private(&host, 443).await.is_none() || egress::local_permitted(&host) && egress::resolve_private(&from, 443).await.is_some()
}

/// How many addresses are followed from one to the next in one call.
const MOVES: usize = 4;

enum Fetched {
    Entry(PageEntry, String),
    /// The page is at another address, which may be opened under the same
    /// rules; how that is known; and whether the one asked for is a page.
    Elsewhere { to: String, how: String, exists: bool },
    /// A finished answer (redirect notice); not an error.
    Message(String),
    Error(String),
}

pub(crate) async fn read_limited(mut response: reqwest::Response, max: usize) -> Result<(Vec<u8>, bool), String> {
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

/// The text of a body in the encoding it is written in: as its header says,
/// or a mark at its start, or the page itself; else UTF-8 where that fits.
pub(crate) fn text_of(content_type: &str, bytes: &[u8]) -> String {
    let named = |text: &str| {
        let at = text.to_ascii_lowercase().find("charset=").or_else(|| text.to_ascii_lowercase().find("encoding="))?;
        let name: String = text[at..].split_once('=')?.1.trim_start_matches(['"', '\'', ' ']).chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect();
        encoding_rs::Encoding::for_label(name.as_bytes())
    };
    if let Some((mark, _)) = encoding_rs::Encoding::for_bom(bytes) {
        return mark.decode(bytes).0.into_owned();
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_string();
    }
    let head: String = bytes.iter().take(2_048).map(|b| if b.is_ascii() { *b as char } else { ' ' }).collect();
    let named = named(content_type).or_else(|| if head.contains('<') { named(&head) } else { None });
    named.unwrap_or(encoding_rs::UTF_8).decode(bytes).0.into_owned()
}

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
    let text = text_of(&lower_ct, bytes);
    if research::exchange::is_answer(final_url) {
        let (title, posts) = research::exchange::posts(&text)?;
        return Ok((Some(title), posts.iter().map(|(place, text)| format!("## {place}\n\n{text}")).collect::<Vec<_>>().join("\n\n"), None));
    }
    let head = text.trim_start().chars().take(200).collect::<String>().to_ascii_lowercase();
    let is_html = lower_ct.contains("html") || head.starts_with("<!doctype html") || head.starts_with("<html");
    if is_html {
        let base = reqwest::Url::parse(final_url).ok();
        let extracted = html::extract(&text, base.as_ref(), false);
        let full = if raw { Some(html::extract(&text, base.as_ref(), true).text) } else { None };
        // With this little text, what a page's scripts add may be all that
        // matters: say it is missing, or it reads as not being there.
        let note = |shown: String| if extracted.scripted && shown.chars().count() < SPARSE_PAGE { format!("{shown}{}{SCRIPTED_NOTE}", own_scripts(&text, base.as_ref())) } else { shown };
        return Ok((extracted.title.clone(), note(extracted.text.clone()), full.map(note)));
    }
    let textual = lower_ct.is_empty()
        || lower_ct.starts_with("text/")
        || ["json", "xml", "javascript", "yaml", "toml", "csv", "markdown", "x-sh", "x-python"].iter().any(|t| lower_ct.contains(t));
    let binary = bytes.iter().take(4096).filter(|b| **b == 0).count() > 0;
    // Servers that do not know a language's files call them plain bytes.
    let textual = textual || std::str::from_utf8(bytes).is_ok();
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
    let exchange = research::exchange::is_answer(target);
    if exchange {
        if let Err(why) = research::exchange::may_ask() {
            return Fetched::Error(why);
        }
    }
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
        if may_follow(ctx, &final_url, &to).await {
            return Fetched::Elsewhere { how: format!("{final_url} redirects to {to}"), to, exists: true };
        }
        return Fetched::Message(format!(
            "URL: {final_url}\nRedirect: HTTP {} to a different host\n\n{final_url} redirects to {to}. WebFetch that URL to read it.",
            status.as_u16()
        ));
    }
    if !status.is_success() {
        let code = status.as_u16();
        citations::record_failure(&ctx.session_id, target, Some(code), "WebFetch");
        if exchange {
            research::exchange::answered(code, &response.text().await.unwrap_or_default());
            return Fetched::Error(format!("Stack Exchange's service for programs answered HTTP {code}. That is final: use another source."));
        }
        let cache_root = cache::cache_root(&ctx.cwd, &ctx.session_dir);
        let close = citations::FetchView::for_session(&ctx.session_id, &cache_root).close_link(&final_url);
        let site = if matches!(code, 404 | 410) && close.is_none() {
            let error_page = read_limited(response, 512 * 1024).await.map(|(b, _)| String::from_utf8_lossy(&b).to_string()).unwrap_or_default();
            let (mut links, near) = tokio::join!(by_its_name(&final_url, cfg), nearby_links(client, &final_url, error_page));
            links.extend(near);
            let mut told = std::collections::HashSet::new();
            links.retain(|link| told.insert(research::normalize_url(link)));
            links.truncate(6);
            links
        } else {
            Vec::new()
        };
        citations::record_seen(&ctx.session_id, site.iter().map(String::as_str));
        if let Some(there) = close.iter().chain(&site).find(|link| matches!(code, 404 | 410) && same_name(link, &final_url) && super::pictures::allowed(ctx, link)) {
            return Fetched::Elsewhere { to: there.clone(), how: format!("{final_url} does not exist (HTTP {code}); {there} is the page of that name"), exists: false };
        }
        return Fetched::Error(not_found_message(code, &final_url, close, &site));
    }
    let content_type = header_value(&response, reqwest::header::CONTENT_TYPE).unwrap_or_default();
    let etag = header_value(&response, reqwest::header::ETAG);
    let last_modified = header_value(&response, reqwest::header::LAST_MODIFIED);
    let (bytes, truncated) = match read_limited(response, MAX_BODY).await {
        Ok(b) => b,
        Err(e) => return Fetched::Error(e),
    };
    if exchange {
        research::exchange::answered(200, &String::from_utf8_lossy(&bytes));
    }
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
        final_url: research::exchange::page(&final_url).unwrap_or(final_url),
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
    page_shown(text, prompt, offset, limit, usize::MAX, &mut Vec::new())
}

/// The same within `room` chars, as more would be cut out of the middle for a
/// small context window, and in `given` which parts of the page these are, in
/// chars.
fn page_shown(text: &str, prompt: &str, offset: Option<usize>, limit: Option<usize>, room: usize, given: &mut Vec<(usize, usize)>) -> String {
    let total = text.chars().count();
    let total_label = research::group_digits(total);
    let headings = chunks::headings_from_markdown(text);
    if offset.is_some() || limit.is_some() {
        let start = offset.unwrap_or(0).min(total);
        let len = limit.unwrap_or(READ_WINDOW).clamp(200, MAX_READ).min(room);
        let end = (start + len).min(total);
        let body = chunks::slice_chars(text, start, end - start);
        given.push((start, end));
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
    if total <= WHOLE_PAGE.min(room) {
        given.push((0, total));
        return text.to_string();
    }
    // Of little room the outline takes little.
    let outline = chunks::outline(&headings, (room / 200).clamp(5, 40));
    let outline_block = if outline.is_empty() { String::new() } else { format!("Outline (offsets are char positions):\n{outline}\n") };
    if !prompt.trim().is_empty() {
        let all = chunks::chunk_text(text, &headings, CHUNK_TARGET);
        // Beside the outline, the footer and the line above each section.
        let left = room.saturating_sub(outline_block.chars().count() + 600);
        let best = chunks::best_chunks(&all, prompt, CHUNK_BUDGET.min(left / 5 * 4));
        if !best.is_empty() {
            let shown: usize = best.iter().map(|c| c.end - c.start).sum();
            let mut out = outline_block;
            out.push_str(&format!("Sections that best match the prompt ({} of {}):\n\n", best.len(), all.len()));
            given.extend(best.iter().map(|c| (c.start, c.end)));
            for c in &best {
                let under = c.heading.as_deref().map(|h| format!(" · under \"{h}\"")).unwrap_or_default();
                let cut = if all.iter().any(|next| next.goes_on && next.start == c.end) { format!(" · goes on at offset {}", c.end) } else { String::new() };
                out.push_str(&format!("[chars {}–{}{under}{cut}]\n{}\n\n", c.start, c.end, c.text.trim()));
            }
            out.push_str(&format!(
                "[Large page: {total_label} chars. Showed the outline and {} best-matching sections ({} chars). Read any part with offset=<char position> (from the outline or a section range) and optional limit (up to {MAX_READ});{} a different prompt picks other sections.]",
                best.len(),
                research::group_digits(shown),
                listings_elsewhere(text, &best).replace('.', ";")
            ));
            return out;
        }
    }
    let window = READ_WINDOW.min(room.saturating_sub(outline_block.chars().count() + 200).max(500)).min(total);
    given.push((0, window));
    let body = chunks::slice_chars(text, 0, window);
    let mut out = outline_block;
    out.push_str(&body);
    out.push_str(&format!(
        "\n\n[Showed chars 0–{} of {total_label}. Continue with offset={window}, or give a prompt to get the sections that best match it.]",
        research::group_digits(window)
    ));
    out
}

/// What a page says to people: its text without what [`own_scripts`] and the
/// note on scripts added.
pub(crate) fn without_programs(text: &str) -> &str {
    let ends = [WRITTEN, LOADED, SCRIPTED_NOTE.trim()].iter().filter_map(|mark| text.match_indices(mark).map(|(at, _)| at).find(|at| *at == 0 || text[..*at].ends_with('\n'))).min();
    text[..ends.unwrap_or(text.len())].trim_end()
}

const WRITTEN: &str = "Programs written into the page:";
const LOADED: &str = "Programs the page loads: ";

/// The programs written into a page itself, and the addresses of those it
/// loads: on a page with hardly any text they are what there is to read.
fn own_scripts(html: &str, base: Option<&reqwest::Url>) -> String {
    static SCRIPT: OnceLock<regex::Regex> = OnceLock::new();
    static NAMED: OnceLock<regex::Regex> = OnceLock::new();
    let script = SCRIPT.get_or_init(|| regex::Regex::new(r"(?is)<script\b([^>]*)>(.*?)</script>").unwrap());
    let named = NAMED.get_or_init(|| regex::Regex::new(r#"(?i)\b(src|type)\s*=\s*["']?([^"'\s>]+)"#).unwrap());
    let (mut written, mut loaded) = (String::new(), Vec::new());
    for found in script.captures_iter(html) {
        let attr = |name: &str| named.captures_iter(&found[1]).find(|c| c[1].eq_ignore_ascii_case(name)).map(|c| c[2].to_string());
        let kind = attr("type").unwrap_or_default().to_ascii_lowercase();
        let body = found[2].trim_matches(['\n', '\r']).trim_end();
        if let Some(src) = attr("src") {
            loaded.extend(base.and_then(|b| b.join(&src).ok()).map(|u| u.to_string()));
        } else if !body.trim().is_empty() && !kind.contains("json") && body.len() / body.lines().count().max(1) < 200 {
            written.push_str(&format!("\n\n```{}\n{body}\n```", if kind.contains("shader") { "glsl" } else { "js" }));
        }
    }
    if !written.is_empty() {
        written.insert_str(0, &format!("\n\n{WRITTEN}"));
    }
    if !loaded.is_empty() {
        written.push_str(&format!("\n\n{LOADED}{}", loaded.join(" ")));
    }
    written
}

/// The source of a program: a file by its own, neither prose nor data.
fn is_program(content_type: &str, url: &str) -> bool {
    const OTHER: &[&str] = &[
        "md", "mdx", "markdown", "txt", "text", "rst", "adoc", "org", "tex", "bib", "html", "htm", "xhtml", "php", "asp", "aspx", "jsp", "pdf", "json", "jsonl", "ndjson", "geojson",
        "csv", "tsv", "xml", "rss", "atom", "yaml", "yml", "toml", "ini", "log", "lock", "svg", "srt", "vtt", "diff", "patch",
    ];
    let kind = content_type.to_ascii_lowercase();
    if ["html", "pdf", "json", "xml", "csv", "markdown"].iter().any(|k| kind.contains(k)) {
        return false;
    }
    let path = url.split(['?', '#']).next().unwrap_or("");
    let name = path.split_once("://").map_or(path, |(_, rest)| rest).split('/').skip(1).last().unwrap_or("");
    name.rsplit_once('.').is_some_and(|(_, end)| {
        let end = end.to_ascii_lowercase();
        (1..=8).contains(&end.len()) && end.chars().all(|c| c.is_ascii_alphanumeric()) && end.chars().any(|c| c.is_ascii_alphabetic()) && !OTHER.contains(&end.as_str())
    })
}

/// A page short enough for one read of which a good part is code, or not
/// much too long and with some: picked sections would leave its programs out.
fn mostly_listings(text: &str) -> bool {
    let total = text.chars().count();
    let code: usize = text.split("\n```").skip(1).step_by(2).map(|part| part.chars().count()).sum();
    code > 0 && total > WHOLE_PAGE && (total <= WHOLE_PAGE * 3 / 2 || total <= MAX_READ && code * 5 >= total)
}

/// Where the code of a long page is that `shown` leaves out.
fn listings_elsewhere(text: &str, shown: &[chunks::Chunk]) -> String {
    let (mut at, mut starts) = (0, Vec::new());
    for (i, part) in text.split("\n```").enumerate() {
        if i % 2 == 1 && !shown.iter().any(|c| c.start <= at && at < c.end) {
            starts.push((at - 4).to_string());
        }
        at += part.chars().count() + 4;
    }
    let more = starts.len().saturating_sub(12);
    starts.truncate(12);
    match (starts.is_empty(), more) {
        (true, _) => String::new(),
        (_, 0) => format!(" Code that is not shown starts at offset {}.", starts.join(", ")),
        _ => format!(" Code that is not shown starts at offset {} and in {more} more places.", starts.join(", ")),
    }
}

/// A program is read from its start on, in long pieces that end with a line.
fn present_program(text: &str, prompt: &str, offset: Option<usize>, limit: Option<usize>, room: usize, given: &mut Vec<(usize, usize)>) -> String {
    let total = text.chars().count();
    let start = offset.unwrap_or(0).min(total);
    // A rest that is short is not worth another read.
    let piece = if total - start <= MAX_READ * 3 / 2 { MAX_READ * 3 / 2 } else { MAX_READ };
    let mut body = chunks::slice_chars(text, start, limit.map_or(piece, |l| l.clamp(200, MAX_READ)).min(room));
    let mut end = start + body.chars().count();
    if end < total {
        if let Some(line) = body.rfind('\n') {
            body.truncate(line + 1);
            end = start + body.chars().count();
        }
    }
    given.push((start, end));
    if start == 0 && end >= total {
        return body;
    }
    let shown = format!("Showed chars {}–{} of {}", research::group_digits(start), research::group_digits(end), research::group_digits(total));
    if end >= total {
        return format!("{body}\n\n[{shown}: the end of the file.]");
    }
    let mut fits: Vec<usize> = if offset.is_none() && !prompt.trim().is_empty() { chunks::best_chunks(&chunks::chunk_text(text, &[], CHUNK_TARGET), prompt, CHUNK_BUDGET).iter().map(|c| c.start).filter(|&at| at >= end).collect() } else { Vec::new() };
    fits.truncate(5);
    let further = if fits.is_empty() { String::new() } else { format!(" Further on, the prompt fits best at offset {}.", fits.iter().map(usize::to_string).collect::<Vec<_>>().join(", ")) };
    format!("{body}\n\n[{shown}: the file goes on. Continue with offset={end}.{further}]")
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
                let body = match client.get(&llms_url).timeout(Duration::from_secs(2)).send().await {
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
        let url = input.get("url").and_then(Value::as_str).map(str::trim).unwrap_or("");
        let web = Web::page(ctx, url, input["prompt"].as_str().or_else(|| input["query"].as_str()).unwrap_or("").trim());
        let mut found = shown_live::watched(web.clone(), web_fetch_unboxed(ctx, input)).await;
        if let Some(web) = web {
            web.over(&found);
        }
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
    let (mut target, rewrite_note) = match rewrite_url(url) {
        Some((to, note)) => (to, Some(note)),
        None => (url.to_string(), None),
    };
    let cfg = ResearchConfig::load();
    let mut moved: Vec<String> = Vec::new();
    // The address the answer may be cited by: never one that does not exist.
    let mut asked = url.to_string();
    let fetched = loop {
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
        match fetched {
            // What stands between is read at once: another call would only
            // repeat the address.
            Fetched::Elsewhere { to, how, exists } if moved.len() < MOVES => {
                if !exists {
                    asked = to.clone();
                }
                target = to;
                moved.push(how);
            }
            other => break other,
        }
    };
    let (entry, source) = match fetched {
        Fetched::Entry(entry, source) => (entry, source),
        Fetched::Elsewhere { how, .. } => return ToolOutcome::err(format!("WebFetch was sent from address to address without reaching a page; the last: {how}. Use another source.")),
        Fetched::Message(text) => return ToolOutcome::ok(text),
        Fetched::Error(text) if moved.is_empty() => return ToolOutcome::err(text),
        Fetched::Error(text) => return ToolOutcome::err(format!("{text} ({})", moved.join("; "))),
    };
    citations::record_fetch(&ctx.session_id, &asked, &entry.final_url, &entry.url);
    let text = if raw { entry.full_text.clone().unwrap_or_else(|| entry.text.clone()) } else { entry.text.clone() };
    let mut out = format!("URL: {}\nContent-Type: {}\n", entry.final_url, entry.content_type);
    if let Some(title) = &entry.title {
        out.push_str(&format!("Title: {title}\n"));
    }
    out.push_str(&format!("Fetched: {source}\n"));
    if let Some(note) = rewrite_note {
        out.push_str(&format!("Rewritten: {note}\n"));
    }
    for how in &moved {
        out.push_str(&format!("Moved: {}\n", research::shorten(how, 300)));
    }
    if entry.content_type.contains("html") {
        out.push_str(if raw { "Extraction: the whole page text (offsets differ from those of the main content)\n" } else { "Extraction: main content only (raw=true for the whole page text)\n" });
    }
    if !prompt.is_empty() {
        out.push_str(&format!("Prompt: {}\n", research::shorten(&prompt, 200)));
    }
    out.push('\n');
    let mut given = Vec::new();
    // Beside what stands above and below it.
    let room = super::fs_tools::output_budget(ctx, usize::MAX).saturating_sub(900).max(1_000);
    if is_program(&entry.content_type, &entry.final_url) || offset.is_none() && limit.is_none() && mostly_listings(&text) {
        out.push_str(&present_program(&text, &prompt, offset, limit, room, &mut given));
    } else {
        out.push_str(&page_shown(&text, &prompt, offset, limit, room, &mut given));
    }
    if let Some(web) = shown_live::now() {
        web.read(entry.title.clone(), entry.final_url.clone(), text, given);
    }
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

    fn present_program(text: &str, prompt: &str, offset: Option<usize>, limit: Option<usize>) -> String {
        super::present_program(text, prompt, offset, limit, usize::MAX, &mut Vec::new())
    }

    #[test]
    fn what_was_given_of_a_page_is_known_by_its_place() {
        let given = |text: &str, prompt: &str, offset| {
            let mut given = Vec::new();
            page_shown(text, prompt, offset, None, usize::MAX, &mut given);
            given
        };
        assert_eq!(given("short page", "", None), [(0, 10)]);
        let long = format!("{}\n\n# Plums\n\n{}", "Words of prose.\n\n".repeat(1_500), "Plums ripen late.\n\n".repeat(20));
        assert_eq!(given(&long, "", None), [(0, READ_WINDOW)]);
        assert_eq!(given(&long, "", Some(200)), [(200, 200 + READ_WINDOW)]);
        let best = given(&long, "when do plums ripen", None);
        assert!(best.iter().any(|(start, end)| chunks::slice_chars(&long, *start, end - start).contains("ripen late")), "{best:?}");
    }

    #[test]
    fn a_small_window_gets_the_part_that_was_asked_for() {
        let page: String = (0..60).map(|i| format!("## Pier {i}\n\n{}\n\n", if i == 40 { "The harbor opens at nine on public holidays.".to_string() } else { format!("Boats of pier {i} are painted in spring. ").repeat(6) })).collect();
        assert!(page.chars().count() < WHOLE_PAGE);
        for room in [2_700, 5_200, 11_800] {
            let mut given = Vec::new();
            let shown = page_shown(&page, "when does the harbor open on public holidays", None, None, room, &mut given);
            assert!(shown.chars().count() <= room && shown.contains("opens at nine"), "{room}: {} {shown}", shown.chars().count());
            assert!(given.iter().any(|(start, end)| chunks::slice_chars(&page, *start, end - start).contains("opens at nine")));
            // Without a question it is the start, and where to go on.
            let start = page_shown(&page, "", None, None, room, &mut Vec::new());
            assert!(start.chars().count() <= room && start.contains("Continue with offset="), "{room}: {}", start.chars().count());
        }
        assert_eq!(page_shown(&page, "", None, None, 20_000, &mut Vec::new()), page);
    }

    #[test]
    fn a_404_names_the_close_link_a_fetched_page_has() {
        let mut view = citations::FetchView::default();
        view.add_doc("https://blog.example.org/feed.xml", "Bash (curl)", "<link href=\"https://blog.example.org/2026/11/12/Release-1.100.0/\"/><link href=\"/2026/10/01/Release-1.99.0/\"/>");
        let wrong = "https://blog.example.org/2026-11-12/Release-1.100.0/";
        let message = not_found_message(404, wrong, view.close_link(wrong), &[]);
        assert_eq!(message, format!("WebFetch got HTTP 404 for {wrong}. A page fetched earlier this session links to https://blog.example.org/2026/11/12/Release-1.100.0/; that is probably the page meant."));
        let other = "https://blog.example.org/about/team";
        assert!(not_found_message(404, other, view.close_link(other), &[]).ends_with("The page does not exist."));
        assert!(!not_found_message(500, wrong, view.close_link(wrong), &["https://blog.example.org/x".into()]).contains("links to"), "only for missing pages");
        let message = not_found_message(404, other, None, &["https://blog.example.org/team".into()]);
        assert!(message.ends_with("\n- https://blog.example.org/team"), "{message}");
        assert_eq!(parent_urls("https://a.example/b/c/d/e.html?q=1#x"), vec!["https://a.example/b/c/d/", "https://a.example/b/c/", "https://a.example/"]);
        assert_eq!(parent_urls("https://a.example/b"), vec!["https://a.example/"]);
        assert!(parent_urls("https://a.example/").is_empty());
    }

    #[test]
    fn a_name_that_is_nearly_right_is_the_page_of_that_name() {
        let wiki = |name: &str| format!("https://wiki.example/wiki/{name}");
        for (wrong, right) in [("Mesoamerican_long_count_calendar", "Mesoamerican_Long_Count_calendar"), ("Tzolk%C2%B4in", "Tzolk%CA%BCin"), ("Tzolk'in", "Tzolk%CA%BCin"), ("Akashi-Kaikyo_Bridge", "Akashi_Kaiky%C5%8D_Bridge")] {
            assert!(same_name(&wiki(wrong), &wiki(right)), "{wrong}");
        }
        assert!(!same_name(&wiki("Maya_calendar_round"), &wiki("Maya_calendar")));
        assert!(!same_name(&wiki("Haab"), "https://other.example/wiki/Haab"));
        assert!(!same_name("https://a.example/doc?id=1", "https://a.example/doc?id=2"));
        assert!(!same_name("https://a.example/v1/install", "https://a.example/v3/install"), "another version");
        assert!(!same_name("https://a.example/v1", "https://a.example/V1"), "too short to tell");
    }

    /// A site on this computer: a page that moved to another host, one whose
    /// name differs in a letter, and the folder that links to it.
    async fn a_small_site() -> u16 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut asked = [0u8; 4096];
                let n = stream.read(&mut asked).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&asked[..n]).to_string();
                let page = |body: &str| format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let answer = match request.split_whitespace().nth(1).unwrap_or("/") {
                    "/old" => format!("HTTP/1.1 301 Moved\r\nLocation: http://localhost:{port}/docs/Install_Guide\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
                    "/docs/" => page("<a href=\"/docs/Install_Guide\">Install</a>"),
                    "/docs/Install_Guide" => page("<main><h1>Install</h1><p>Turn the key twice.</p></main>"),
                    _ => "HTTP/1.1 404 Not Found\r\nContent-Type: text/html\r\nContent-Length: 4\r\nConnection: close\r\n\r\ngone".to_string(),
                };
                let _ = stream.write_all(answer.as_bytes()).await;
            }
        });
        port
    }

    #[tokio::test]
    async fn a_page_that_moved_or_is_misspelt_is_read_in_the_same_call() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ToolContext { session_id: format!("moved-{}", uuid::Uuid::new_v4().simple()), ..crate::tools::tests::test_context(dir.path()) };
        let port = a_small_site().await;
        for host in ["127.0.0.1", "localhost"] {
            crate::security::egress::permit_local(host);
        }
        let moved = web_fetch(&ctx, &serde_json::json!({"url": format!("http://127.0.0.1:{port}/old")})).await;
        assert!(!moved.is_error && moved.output.contains("Turn the key twice.") && moved.output.contains(&format!("/old redirects to http://localhost:{port}/docs/Install_Guide")), "{}", moved.output);
        let wrong = format!("http://127.0.0.1:{port}/docs/install-guide");
        let named = web_fetch(&ctx, &serde_json::json!({"url": wrong})).await;
        assert!(!named.is_error && named.output.contains("Turn the key twice.") && named.output.contains("does not exist (HTTP 404)"), "{}", named.output);
        let cache = cache::cache_root(&ctx.cwd, &ctx.session_dir);
        assert!(citations::fetched_page(&ctx.session_id, &wrong, &cache).is_none(), "what does not exist is no source");
        let gone = web_fetch(&ctx, &serde_json::json!({"url": format!("http://127.0.0.1:{port}/docs/prices")})).await;
        assert!(gone.is_error && gone.output.contains("does not exist"), "{}", gone.output);
    }

    #[test]
    fn a_search_names_the_places_that_know_by_its_own_words() {
        assert_eq!(sites_by_word("why does bread dough collapse, baking"), ["cooking.stackexchange.com", "stackoverflow.com"]);
        assert_eq!(sites_by_word("rename a branch"), ["stackoverflow.com"]);
        assert_eq!(sites_by_word("quantum optics of lens cameras").len(), 3);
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

    #[test]
    fn a_program_is_shown_whole_and_goes_on_at_a_line() {
        assert!(is_program("text/plain; charset=utf-8", "https://raw.githubusercontent.com/a/b/main/src/Water.js"));
        assert!(is_program("application/octet-stream", "https://a.example/sky.frag?v=2"));
        for (kind, url) in [("text/plain", "https://a.example/notes.txt"), ("text/plain", "https://raw.githubusercontent.com/a/b/main/README.md"), ("text/html", "https://a.example/a.js"), ("text/plain", "https://a.example"), ("text/plain", "https://a.example/v1.2")] {
            assert!(!is_program(kind, url), "{url}");
        }
        let program: String = (0..5000).map(|i| format!("let v{i} = {i};\n")).collect();
        let first = present_program(&program, "v3999", None, None);
        let end: usize = first.split("offset=").nth(1).unwrap().split('.').next().unwrap().parse().unwrap();
        assert!(end > 39_900 && first.contains("the prompt fits best at offset"), "{}", &first[first.len() - 200..]);
        let rest = present_program(&program, "v3999", Some(end), None);
        assert_eq!(format!("{}{}", first.split("\n\n[Showed").next().unwrap(), rest.split("\n\n[Showed").next().unwrap()), program);
        assert_eq!(present_program("a = 1\n", "", None, None), "a = 1\n");
        let post = |code: &str| format!("{}\n```\n{}\n```\nend", "Words of prose. ".repeat(900), code.repeat(500));
        assert!(mostly_listings(&post("x = f(x);\n")) && mostly_listings(&post("x=1;\n")) && !mostly_listings(&"Words of prose. ".repeat(1_100)));
        let long = format!("{}\n```\n{}\n```\n{}", "Words of prose.\n\n".repeat(1_200), "x = f(x);\n".repeat(20), "Apples grow here.\n\n".repeat(900));
        let view = present_page(&long, "apples", None, None);
        assert!(!mostly_listings(&long) && view.contains(&format!("Code that is not shown starts at offset {};", "Words of prose.\n\n".len() * 1_200)), "{}", &view[view.len() - 400..]);
        assert_eq!(present_program(&"y = 1;\n".repeat(7_000), "", None, None).len(), 49_000);
    }

    #[test]
    fn a_page_without_text_shows_its_own_programs() {
        let page = "<html><head><script type=\"application/ld+json\">{\"a\":1}</script><script src=\"lib/a.js\"></script></head><body><div id=x></div><script type=\"x-shader/x-vertex\">\nvoid main() {\n  gl_Position = p;\n}\n</script><script type=module>\nimport * as T from 'three';\n</script></body></html>";
        let text = page_text("text/html", page.as_bytes(), "https://a.example/demo/", false).unwrap().1;
        assert!(text.contains("```glsl\nvoid main() {\n  gl_Position = p;\n}\n```") && text.contains("```js\nimport * as T from 'three';\n```"), "{text}");
        assert!(text.contains("https://a.example/demo/lib/a.js") && !text.contains("\"a\":1"), "{text}");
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
    fn a_search_that_is_cut_short_says_what_it_had() {
        let hit = |title: &str| rank::SearchHit { title: title.into(), url: format!("https://a.example/{}", title.len()), snippet: String::new(), date: None, backend: "one".into(), position: 1 };
        let part = |good, title: &str| Report { good, lists: vec![vec![hit(title)]], used: vec!["one (1)".into()], ..Default::default() };
        let input = serde_json::json!({"query": "lime mortar"});
        let cut = cut_short(&input, "took too long and was ended", vec![part(0, "Scooters"), part(1, "Lime mortar mix")]);
        assert!(!cut.is_error && cut.output.contains("Lime mortar mix") && !cut.output.contains("Scooters") && cut.output.contains("was ended"), "{}", cut.output);
        assert!(cut_short(&input, "broke off", Vec::new()).output.contains("says nothing about the query"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_task_that_blocks_its_thread_does_not_hold_up_the_answer() {
        let mut stuck = Ends(tokio::spawn(async { std::thread::sleep(Duration::from_millis(900)) }));
        let began = Instant::now();
        assert!(tokio::time::timeout(Duration::from_millis(100), &mut stuck.0).await.is_err());
        drop(stuck);
        assert!(began.elapsed() < Duration::from_millis(700));
    }

    #[tokio::test]
    async fn of_two_ways_to_search_the_second_waits_only_while_the_first_may_answer() {
        let way = |ms: u64, good: usize| async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            Report { good, used: vec![format!("after {ms}")], ..Default::default() }
        };
        let head = Duration::from_millis(300);
        let began = Instant::now();
        let (report, led) = in_turn(way(10, 1), way(1, 1), head).await;
        assert!(led && report.used == ["after 10"], "{:?}", report.used);
        // One that found nothing is not waited out.
        let (report, led) = in_turn(way(10, 0), way(1, 1), head).await;
        assert!(!led && report.good == 1 && began.elapsed() < head, "{:?}", began.elapsed());
        let (report, led) = in_turn(way(5_000, 1), way(1, 1), Duration::from_millis(20)).await;
        assert!(!led && report.used == ["after 1"], "{:?}", report.used);
        // The second has nothing: then the first is waited for.
        let (report, led) = in_turn(way(60, 1), way(1, 0), Duration::from_millis(5)).await;
        assert!(led && report.good == 1);
    }

    #[test]
    fn engines_that_never_answered_say_nothing_about_the_query() {
        let report = |answered| crate::research::chain::Report { answered, problems: vec!["exa failed (timed out)".into(), "firecrawl blocked (free allowance used up for now)".into()], ..Default::default() };
        let silent = nothing_found(&report(0));
        assert!(silent.contains("says nothing about the query") && silent.contains("exa failed (timed out)") && !silent.contains("found no results"), "{silent}");
        assert!(silent.contains("asked again by themselves") && without_engines(&report(0)).contains("exa failed (timed out)"));
        assert!(nothing_found(&report(1)).contains("found no results"));
        assert!(silent.contains("refused, not empty"));
        let mut one = report(1);
        one.problems.push("mwmbl returned nothing".into());
        assert!(!engines_spoke(&one), "one small index is not the engines");
        one.good = 1;
        assert!(engines_spoke(&one) && engines_spoke(&crate::research::chain::Report { answered: 1, ..Default::default() }));
        assert_eq!(named_subject("crafts.stackexchange.com\nSubject: lime mortar.").as_deref(), Some("lime mortar"));
        assert_eq!(named_subject("physics.stackexchange.com, stackoverflow.com"), None);
        assert_eq!(named_sites("1. Physics.StackExchange.com, https://space.stackexchange.com/ and evil.example, stackoverflow.com."), ["physics.stackexchange.com", "space.stackexchange.com", "stackoverflow.com"]);
        assert_eq!(named_sites("I do not know"), ["stackoverflow.com"]);
        assert_eq!(grouped(&["exa skipped (rested)".into(), "you failed (x)".into(), "mwmbl skipped (rested)".into()]), "exa, mwmbl skipped (rested); you failed (x)");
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
    fn pages_in_older_encodings_are_readable() {
        let (sjis, _, _) = encoding_rs::SHIFT_JIS.encode("<html><head><meta charset=\"Shift_JIS\"><title>坊っちゃん</title></head><body><p>親譲りの無鉄砲で小供の時から損ばかりしている。</p></body></html>");
        let (title, text, _) = page_text("text/html", &sjis, "https://x.example/", false).unwrap();
        assert!(title.as_deref() == Some("坊っちゃん") && text.contains("親譲りの無鉄砲"), "{text}");
        assert_eq!(text_of("text/plain; charset=ISO-8859-1", b"caf\xe9"), "café");
        assert_eq!(text_of("text/plain; charset=ISO-8859-1", "café".as_bytes()), "café", "a header that is wrong");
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

    #[test]
    fn what_places_brought_is_ordered_by_fit_and_what_fits_nothing_is_last() {
        let hit = |title: &str, snippet: &str, backend: &str, position: usize| rank::SearchHit { title: title.into(), url: format!("https://{backend}.example/{position}"), snippet: snippet.into(), date: None, backend: backend.into(), position };
        let mut lists = vec![
            vec![hit("someone/ApexPlanet_Task", "Sharpening my skills through hands-on tasks in this environment.", "github", 1)],
            vec![hit("Plane (tool)", "The iron of a plane is held by the frog.", "wikipedia", 1), hit("Hand plane sharpening", "How to sharpen the iron.", "wikipedia", 8)],
        ];
        assert!(by_fit(&mut lists, "how to sharpen a hand plane iron", &[]));
        let order: Vec<String> = rank::merge_rank(&lists, "how to sharpen a hand plane iron", &ResearchConfig::default()).into_iter().map(|r| r.title).collect();
        assert_eq!(order, ["Hand plane sharpening", "Plane (tool)", "someone/ApexPlanet_Task"]);
        // When nothing fits, the answer says so.
        let mut lists = vec![vec![hit("Weather", "Rain.", "wikipedia", 1)]];
        assert!(!by_fit(&mut lists, "how to sharpen a hand plane iron", &[]) && lists[0].len() == 1);
    }
}
