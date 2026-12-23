//! Search backends: request building, response parsing, block detection,
//! and per-backend health (cooldown with jittered backoff, pacing).
//!
//! Keyless chain (in order): Bing RSS, DuckDuckGo HTML, Mojeek HTML,
//! Marginalia's public API, plus arXiv for paper questions. A configured
//! SearXNG instance or keyed API (Brave, Tavily, Exa) goes first.

use super::html::{strip_html, unescape};
use super::rank::SearchHit;
use super::{shorten, ResearchConfig};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BackendKind {
    Searxng,
    Brave,
    Tavily,
    Exa,
    Bing,
    DuckDuckGo,
    Mojeek,
    Marginalia,
    Arxiv,
}

pub const KEYLESS: [BackendKind; 4] = [BackendKind::Bing, BackendKind::DuckDuckGo, BackendKind::Mojeek, BackendKind::Marginalia];

impl BackendKind {
    pub fn name(self) -> &'static str {
        match self {
            BackendKind::Searxng => "searxng",
            BackendKind::Brave => "brave",
            BackendKind::Tavily => "tavily",
            BackendKind::Exa => "exa",
            BackendKind::Bing => "bing",
            BackendKind::DuckDuckGo => "duckduckgo",
            BackendKind::Mojeek => "mojeek",
            BackendKind::Marginalia => "marginalia",
            BackendKind::Arxiv => "arxiv",
        }
    }

    pub fn from_name(name: &str) -> Option<BackendKind> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "searxng" | "searx" => BackendKind::Searxng,
            "brave" => BackendKind::Brave,
            "tavily" => BackendKind::Tavily,
            "exa" => BackendKind::Exa,
            "bing" => BackendKind::Bing,
            "duckduckgo" | "ddg" => BackendKind::DuckDuckGo,
            "mojeek" => BackendKind::Mojeek,
            "marginalia" => BackendKind::Marginalia,
            "arxiv" => BackendKind::Arxiv,
            _ => return None,
        })
    }

    fn configured(self, cfg: &ResearchConfig) -> bool {
        match self {
            BackendKind::Searxng => cfg.searxng_url.is_some(),
            BackendKind::Brave => cfg.brave_key.is_some(),
            BackendKind::Tavily => cfg.tavily_key.is_some(),
            BackendKind::Exa => cfg.exa_key.is_some(),
            _ => true,
        }
    }
}

/// Whether a query is about papers (adds arXiv to the chain).
pub fn looks_paper_query(query: &str) -> bool {
    let lower = query.to_ascii_lowercase();
    ["arxiv", "paper", "papers", "preprint", "survey", "study", "studies", "benchmark", "journal", "literature", "doi"]
        .iter()
        .any(|kw| lower.split(|c: char| !c.is_alphanumeric()).any(|w| w == *kw))
}

/// The backends to try, in order.
pub fn chain(cfg: &ResearchConfig, papers: bool) -> Vec<BackendKind> {
    let mut out: Vec<BackendKind> = Vec::new();
    let configured = [BackendKind::Searxng, BackendKind::Brave, BackendKind::Tavily, BackendKind::Exa];
    match &cfg.backends {
        Some(names) => {
            for kind in names.iter().filter_map(|n| BackendKind::from_name(n)) {
                if kind.configured(cfg) && !out.contains(&kind) {
                    out.push(kind);
                }
            }
            // Configured keyed backends the list forgot still come first.
            for kind in configured.iter().rev() {
                if kind.configured(cfg) && !out.contains(kind) {
                    out.insert(0, *kind);
                }
            }
        }
        None => {
            out.extend(configured.iter().copied().filter(|k| k.configured(cfg)));
            out.extend(KEYLESS);
        }
    }
    if papers && !out.contains(&BackendKind::Arxiv) {
        let pos = out.iter().position(|k| KEYLESS.contains(k)).map(|p| p + 1).unwrap_or(out.len());
        out.insert(pos.min(out.len()), BackendKind::Arxiv);
    }
    out
}

pub fn encode_component(input: &str, space_plus: bool) -> String {
    let mut out = String::new();
    for byte in input.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(*byte as char),
            b' ' if space_plus => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub enum Method {
    Get,
    Post(Value),
}

#[derive(Debug, Clone)]
pub struct Request {
    pub url: String,
    pub method: Method,
    /// Header values may hold API keys: never log or print them.
    pub headers: Vec<(String, String)>,
}

pub fn build_request(kind: BackendKind, query: &str, cfg: &ResearchConfig) -> Request {
    let q = encode_component(query, true);
    let get = |url: String| Request { url, method: Method::Get, headers: Vec::new() };
    match kind {
        BackendKind::Bing => get(format!("https://www.bing.com/search?format=rss&q={q}&setlang=en-us&cc=US")),
        BackendKind::DuckDuckGo => get(format!("https://html.duckduckgo.com/html/?q={q}")),
        BackendKind::Mojeek => get(format!("https://www.mojeek.com/search?q={q}")),
        BackendKind::Marginalia => {
            get(format!("https://api.marginalia.nu/public/search/{}?count=10", encode_component(query, false)))
        }
        BackendKind::Arxiv => get(format!(
            "https://export.arxiv.org/api/query?search_query=all:{q}&start=0&max_results=5&sortBy=relevance"
        )),
        BackendKind::Searxng => get(format!(
            "{}/search?q={q}&format=json",
            cfg.searxng_url.as_deref().unwrap_or("").trim_end_matches('/')
        )),
        BackendKind::Brave => Request {
            url: format!("https://api.search.brave.com/res/v1/web/search?q={q}&count=10"),
            method: Method::Get,
            headers: vec![
                ("Accept".into(), "application/json".into()),
                ("X-Subscription-Token".into(), cfg.brave_key.clone().unwrap_or_default()),
            ],
        },
        BackendKind::Tavily => Request {
            url: "https://api.tavily.com/search".into(),
            method: Method::Post(json!({"query": query, "max_results": 10})),
            headers: vec![("Authorization".into(), format!("Bearer {}", cfg.tavily_key.clone().unwrap_or_default()))],
        },
        BackendKind::Exa => Request {
            url: "https://api.exa.ai/search".into(),
            method: Method::Post(json!({"query": query, "numResults": 10, "contents": {"text": {"maxCharacters": 400}}})),
            headers: vec![("x-api-key".into(), cfg.exa_key.clone().unwrap_or_default())],
        },
    }
}

/// What one backend request produced.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Results(Vec<SearchHit>),
    /// CAPTCHA, challenge page, rate limit (HTTP 202/403/429).
    Blocked(String),
    /// A page that parsed to nothing.
    Empty,
    /// Network error or another HTTP failure.
    Failed(String),
}

/// Detect a block page whatever the status: CAPTCHAs and bot challenges.
pub fn block_reason(status: u16, body: &str) -> Option<String> {
    match status {
        202 => return Some("HTTP 202 challenge".into()),
        429 => return Some("rate limited (HTTP 429)".into()),
        403 => return Some("forbidden (HTTP 403)".into()),
        _ => {}
    }
    let head: String = body.chars().take(60_000).collect::<String>().to_ascii_lowercase();
    let title = super::html::title_of(&head).unwrap_or_default();
    let markers = [
        "anomaly-modal",
        "challenge-form",
        "g-recaptcha",
        "h-captcha",
        "cf-chl-",
        "unusual traffic",
        "are you a robot",
        "confirm this search was made by a human",
        "javascript is required to complete this challenge",
        "detected unusual activity",
    ];
    if title.contains("captcha") || title.contains("just a moment") || title.contains("attention required") {
        return Some("CAPTCHA page".into());
    }
    markers.iter().find(|m| head.contains(*m)).map(|_| "CAPTCHA page".into())
}

pub fn classify(kind: BackendKind, status: u16, body: &str) -> Outcome {
    if let Some(reason) = block_reason(status, body) {
        return Outcome::Blocked(reason);
    }
    if !(200..300).contains(&status) {
        return Outcome::Failed(format!("HTTP {status}"));
    }
    let hits = match kind {
        BackendKind::Bing => parse_bing_rss(body),
        BackendKind::DuckDuckGo => parse_duckduckgo(body),
        BackendKind::Mojeek => parse_mojeek(body),
        BackendKind::Marginalia => parse_json_results(body, "results", "url", "title", &["description"], &[]),
        BackendKind::Arxiv => parse_arxiv_atom(body),
        BackendKind::Searxng => parse_json_results(body, "results", "url", "title", &["content"], &["publishedDate"]),
        BackendKind::Brave => parse_brave(body),
        BackendKind::Tavily => parse_json_results(body, "results", "url", "title", &["content"], &["published_date"]),
        BackendKind::Exa => parse_json_results(body, "results", "url", "title", &["text", "summary"], &["publishedDate"]),
    };
    let hits: Vec<SearchHit> = hits
        .into_iter()
        .enumerate()
        .map(|(i, mut h)| {
            h.backend = kind.name().to_string();
            h.position = i + 1;
            h
        })
        .collect();
    if hits.is_empty() {
        Outcome::Empty
    } else {
        Outcome::Results(hits)
    }
}

fn hit(title: &str, url: &str, snippet: &str, date: Option<String>) -> SearchHit {
    SearchHit {
        title: shorten(title, 200),
        url: url.trim().to_string(),
        snippet: shorten(snippet, 320),
        date: date.filter(|d| !d.is_empty()),
        backend: String::new(),
        position: 0,
    }
}

fn clean(fragment: &str) -> String {
    strip_html(fragment).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Dates as YYYY-MM-DD from RFC 2822 (`Tue, 22 Dec 2026 17:29:00 GMT`) or
/// RFC 3339-ish (`2026-12-22T…`).
pub fn normalize_date(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(d) = chrono::DateTime::parse_from_rfc2822(raw) {
        return Some(d.format("%Y-%m-%d").to_string());
    }
    let prefix: String = raw.chars().take(10).collect();
    if chrono::NaiveDate::parse_from_str(&prefix, "%Y-%m-%d").is_ok() {
        return Some(prefix);
    }
    None
}

fn strip_cdata(text: &str) -> String {
    let trimmed = text.trim();
    trimmed
        .strip_prefix("<![CDATA[")
        .and_then(|r| r.strip_suffix("]]>"))
        .map(str::to_string)
        .unwrap_or_else(|| trimmed.to_string())
}

fn xml_field(block: &str, tag: &str) -> String {
    let pattern = format!(r"(?is)<{tag}(?:\s[^>]*)?>(.*?)</{tag}>");
    Regex::new(&pattern)
        .ok()
        .and_then(|re| re.captures(block).map(|c| c[1].to_string()))
        .unwrap_or_default()
}

pub fn parse_bing_rss(xml: &str) -> Vec<SearchHit> {
    let Ok(item_re) = Regex::new(r"(?is)<item>(.*?)</item>") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for caps in item_re.captures_iter(xml) {
        let block = &caps[1];
        // Feed text is escaped HTML: unescape, then strip the tags it holds.
        let title = clean(&unescape(&strip_cdata(&xml_field(block, "title"))));
        let link = unescape(&strip_cdata(&xml_field(block, "link")));
        let snippet = clean(&unescape(&strip_cdata(&xml_field(block, "description"))));
        let date = normalize_date(&xml_field(block, "pubDate"));
        if !title.is_empty() && link.starts_with("http") {
            out.push(hit(&title, &link, &snippet, date));
        }
    }
    out
}

fn ddg_url(raw: &str) -> String {
    let decoded = unescape(raw);
    let decoded = if decoded.starts_with("//") { format!("https:{decoded}") } else { decoded };
    if let Some(pos) = decoded.find("uddg=") {
        let encoded = decoded[pos + 5..].split('&').next().unwrap_or("");
        return percent_decode(encoded);
    }
    decoded
}

pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(value) = u8::from_str_radix(hex, 16) {
                out.push(value);
                i += 3;
                continue;
            }
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

pub fn parse_duckduckgo(html: &str) -> Vec<SearchHit> {
    let link_res = [
        r#"(?is)<a[^>]*class=["'][^"']*(?:result__a|result-link)[^"']*["'][^>]*href=["']([^"']+)["'][^>]*>(.*?)</a>"#,
        r#"(?is)<a[^>]*href=["']([^"']+)["'][^>]*class=["'][^"']*(?:result__a|result-link)[^"']*["'][^>]*>(.*?)</a>"#,
    ];
    let snippet_re = Regex::new(
        r#"(?is)<(?:a|td|div)[^>]*class=["'][^"']*(?:result__snippet|result-snippet)[^"']*["'][^>]*>(.*?)</(?:a|td|div)>"#,
    )
    .ok();
    let snippets: Vec<String> = snippet_re
        .map(|re| re.captures_iter(html).map(|c| clean(&c[1])).collect())
        .unwrap_or_default();
    let mut links: Vec<(String, String)> = Vec::new();
    for pattern in link_res {
        if let Ok(re) = Regex::new(pattern) {
            for caps in re.captures_iter(html) {
                let url = ddg_url(&caps[1]);
                let title = clean(&caps[2]);
                if url.starts_with("http") && !title.is_empty() && !url.contains("duckduckgo.com/y.js") {
                    links.push((url, title));
                }
            }
        }
        if !links.is_empty() {
            break;
        }
    }
    links
        .into_iter()
        .enumerate()
        .map(|(i, (url, title))| hit(&title, &url, snippets.get(i).map(String::as_str).unwrap_or(""), None))
        .collect()
}

pub fn parse_mojeek(html: &str) -> Vec<SearchHit> {
    let Ok(li_re) = Regex::new(r"(?is)<li[^>]*>(.*?)</li>") else {
        return Vec::new();
    };
    let Some(start) = html.find("results-standard") else {
        return Vec::new();
    };
    let section = &html[start..];
    let section = &section[..section.find("</ul>").unwrap_or(section.len())];
    let title_re = Regex::new(r#"(?is)<h2[^>]*>.*?<a[^>]*href=["']([^"']+)["'][^>]*>(.*?)</a>"#).unwrap();
    let title_class_re = Regex::new(r#"(?is)<a[^>]*class=["'][^"']*\btitle\b[^"']*["'][^>]*href=["']([^"']+)["'][^>]*>(.*?)</a>"#).unwrap();
    let snippet_re = Regex::new(r#"(?is)<p[^>]*class=["'][^"']*\bs\b[^"']*["'][^>]*>(.*?)</p>"#).unwrap();
    let date_re = Regex::new(r#"(?is)class=["'][^"']*\b(?:mdate|date)\b[^"']*["'][^>]*>(.*?)<"#).unwrap();
    let mut out = Vec::new();
    for caps in li_re.captures_iter(section) {
        let block = &caps[1];
        let Some(t) = title_re.captures(block).or_else(|| title_class_re.captures(block)) else {
            continue;
        };
        let url = unescape(&t[1]);
        let title = clean(&t[2]);
        let snippet = snippet_re.captures(block).map(|c| clean(&c[1])).unwrap_or_default();
        let date = date_re.captures(block).and_then(|c| normalize_date(&clean(&c[1])));
        if url.starts_with("http") && !title.is_empty() {
            out.push(hit(&title, &url, &snippet, date));
        }
    }
    out
}

pub fn parse_arxiv_atom(xml: &str) -> Vec<SearchHit> {
    let Ok(entry_re) = Regex::new(r"(?is)<entry>(.*?)</entry>") else {
        return Vec::new();
    };
    entry_re
        .captures_iter(xml)
        .filter_map(|caps| {
            let block = &caps[1];
            let title = clean(&xml_field(block, "title"));
            let link = xml_field(block, "id").trim().to_string();
            let summary = clean(&xml_field(block, "summary"));
            let date = normalize_date(&xml_field(block, "published"));
            (!title.is_empty() && link.starts_with("http")).then(|| hit(&title, &link, &summary, date))
        })
        .collect()
}

/// A JSON API's `results` array of objects.
fn parse_json_results(body: &str, list: &str, url: &str, title: &str, snippet: &[&str], date: &[&str]) -> Vec<SearchHit> {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let Some(items) = value.get(list).and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let s = |k: &str| item.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
            let link = s(url);
            let text = snippet.iter().map(|k| s(k)).find(|t| !t.is_empty()).unwrap_or_default();
            let when = date.iter().map(|k| s(k)).find(|t| !t.is_empty()).and_then(|d| normalize_date(&d));
            let t = clean(&s(title));
            let t = if t.is_empty() { link.clone() } else { t };
            link.starts_with("http").then(|| hit(&t, &link, &clean(&text), when))
        })
        .collect()
}

fn parse_brave(body: &str) -> Vec<SearchHit> {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let inner = value.get("web").cloned().unwrap_or(Value::Null);
    parse_json_results(&inner.to_string(), "results", "url", "title", &["description"], &["page_age", "age"])
}

// ── Health: cooldowns, backoff, pacing ──────────────────────────────────

#[derive(Debug, Default, Clone)]
struct State {
    strikes: u32,
    cooldown_until: Option<Instant>,
    reason: String,
    next_slot: Option<Instant>,
}

/// Per-backend health for this process (one session and its subagents).
#[derive(Debug, Default)]
pub struct Health {
    states: HashMap<BackendKind, State>,
}

/// Cooldown after `strikes` consecutive failures: 60 s for blocks and 20 s
/// for soft failures (empty page, network error), doubling per strike,
/// capped at 30 minutes, then scaled by a jitter factor in 0.8..1.2.
pub fn cooldown(strikes: u32, soft: bool, jitter: f64) -> Duration {
    let base = if soft { 20.0 } else { 60.0 };
    let exp = 2f64.powi(strikes.saturating_sub(1).min(10) as i32);
    let secs = (base * exp).min(1800.0) * (0.8 + 0.4 * jitter.clamp(0.0, 1.0));
    Duration::from_secs_f64(secs)
}

/// A jitter fraction in 0..1 (not deterministic; tests pass their own).
pub fn random_jitter() -> f64 {
    (uuid::Uuid::new_v4().as_u128() % 10_000) as f64 / 10_000.0
}

impl Health {
    /// `Err((remaining, reason))` while the backend is cooling down.
    pub fn available(&self, kind: BackendKind, now: Instant) -> Result<(), (Duration, String)> {
        match self.states.get(&kind).and_then(|s| s.cooldown_until.map(|u| (u, s.reason.clone()))) {
            Some((until, reason)) if until > now => Err((until - now, reason)),
            _ => Ok(()),
        }
    }

    pub fn record(&mut self, kind: BackendKind, outcome: &Outcome, now: Instant, jitter: f64) {
        let state = self.states.entry(kind).or_default();
        let (soft, reason) = match outcome {
            Outcome::Results(_) => {
                state.strikes = 0;
                state.cooldown_until = None;
                state.reason.clear();
                return;
            }
            Outcome::Blocked(reason) => (false, reason.clone()),
            Outcome::Empty => (true, "empty result page".to_string()),
            Outcome::Failed(reason) => (true, reason.clone()),
        };
        state.strikes += 1;
        state.reason = reason;
        state.cooldown_until = Some(now + cooldown(state.strikes, soft, jitter));
    }

    /// Reserve the next request slot for a backend; returns how long to
    /// wait first so requests to one backend are at least `interval` apart.
    pub fn reserve(&mut self, kind: BackendKind, now: Instant, interval: Duration) -> Duration {
        let state = self.states.entry(kind).or_default();
        let at = match state.next_slot {
            Some(next) if next > now => next,
            _ => now,
        };
        state.next_slot = Some(at + interval);
        at - now
    }
}

pub fn health() -> &'static Mutex<Health> {
    static HEALTH: OnceLock<Mutex<Health>> = OnceLock::new();
    HEALTH.get_or_init(|| Mutex::new(Health::default()))
}

/// "2m", "45s".
pub fn short_duration(d: Duration) -> String {
    let secs = d.as_secs().max(1);
    if secs >= 60 {
        format!("{}m", secs.div_ceil(60))
    } else {
        format!("{secs}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The challenge DuckDuckGo served (HTTP 202) during development, trimmed.
    const DDG_CHALLENGE: &str = r#"<!DOCTYPE html><html lang="en"><head><link rel="canonical" href="https://duckduckgo.com/"><title></title></head><body>
<form id="img-form" action="//duckduckgo.com/anomaly.js?sv=html&cc=sre" method="POST"><div class="anomaly-modal__mask">
<div class="anomaly-modal__modal  is-ie" data-testid="anomaly-modal"><div class="anomaly-modal__title">Unfortunately, bots use DuckDuckGo too.</div>
<div class="anomaly-modal__description">Please complete the following challenge to confirm this search was made by a human.</div></div></div></form></body></html>"#;

    /// Mojeek's CAPTCHA page (HTTP 200) seen during development, trimmed.
    const MOJEEK_CAPTCHA: &str = r#"<!DOCTYPE html><html lang="en"><head><meta charset="UTF-8"><title>Captcha</title></head><body data-theme="light" class="home"><div class="header"><a href="https://www.mojeek.com/"><img src="/logos/logo_cc.svg" alt="Mojeek"></a></div><p>JavaScript is required to complete this challenge. Please enable it and reload the page.</p></body></html>"#;

    const DDG_RESULTS: &str = r#"<div class="result results_links"><h2 class="result__title"><a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fdocs.rs%2Ftokio%2Flatest%2Ftokio%2Fmacro.select.html&amp;rut=abc">select in <b>tokio</b> - Rust</a></h2>
<a class="result__snippet" href="x">Waits on multiple concurrent branches, returning when the <b>first</b> branch completes.</a></div>
<div class="result"><a rel="nofollow" class="result__a" href="https://tokio.rs/tokio/tutorial/select">Select | Tokio</a><a class="result__snippet">Tutorial chapter.</a></div>"#;

    const BING_RSS: &str = r#"<?xml version="1.0" encoding="utf-8" ?><rss version="2.0"><channel><title>Bing: tokio select macro</title><link>http://www.bing.com:80/search?q=tokio+select+macro</link>
<item><title>Tokio - An asynchronous Rust runtime</title><link>https://tokio.rs/</link><description>Tokio is a runtime for writing reliable asynchronous applications with Rust.</description><pubDate>Tue, 22 Dec 2026 17:29:00 GMT</pubDate></item>
<item><title>select in tokio - Rust &amp; more</title><link>https://docs.rs/tokio/latest/tokio/macro.select.html</link><description>Learn &lt;b&gt;select&lt;/b&gt; today</description></item>
<item><title><![CDATA[Third]]></title><link>https://example.org/three</link><description><![CDATA[A third]]></description></item></channel></rss>"#;

    const MOJEEK_RESULTS: &str = r#"<div class="results"><ul class="results-standard">
<li class="r1"><a class="ob" href="https://tokio.rs/tokio/tutorial/select"><p class="i">tokio.rs</p></a><h2><a class="title" href="https://tokio.rs/tokio/tutorial/select">Select | Tokio - An asynchronous Rust runtime</a></h2><p class="s">The <strong>select</strong>! macro allows waiting on multiple async computations.</p><p class="mdate">2026-11-02</p></li>
<li class="r2"><h2><a href="https://users.rust-lang.org/t/select/1">tokio select question</a></h2><p class="s">Forum thread.</p></li>
</ul></div>"#;

    /// Marginalia's public API response shape (seen during development), trimmed.
    const MARGINALIA: &str = r#"{"license":"CC-BY-NC-SA 4.0","page":1,"pages":11,"query":"tokio select","results":[{"url":"https://users.rust-lang.org/t/tokio-select-futures-composition/126661","title":"Tokio select! futures composition - help","description":"Extracted select async fn sub_select, tokio::select","quality":3.54,"format":"html","resultsFromDomain":158,"details":[[]]}]}"#;

    #[test]
    fn detects_blocks_and_captchas() {
        assert_eq!(classify(BackendKind::DuckDuckGo, 202, DDG_CHALLENGE), Outcome::Blocked("HTTP 202 challenge".into()));
        // Same page with a 200 status is still a block.
        assert_eq!(classify(BackendKind::DuckDuckGo, 200, DDG_CHALLENGE), Outcome::Blocked("CAPTCHA page".into()));
        assert_eq!(classify(BackendKind::Mojeek, 200, MOJEEK_CAPTCHA), Outcome::Blocked("CAPTCHA page".into()));
        assert!(matches!(classify(BackendKind::Bing, 429, ""), Outcome::Blocked(_)));
        assert_eq!(classify(BackendKind::Bing, 200, "<rss><channel></channel></rss>"), Outcome::Empty);
        assert_eq!(classify(BackendKind::Marginalia, 504, "<html>504 Gateway Time-out</html>"), Outcome::Failed("HTTP 504".into()));
    }

    #[test]
    fn parses_each_backend() {
        let Outcome::Results(ddg) = classify(BackendKind::DuckDuckGo, 200, DDG_RESULTS) else { panic!() };
        assert_eq!(ddg.len(), 2);
        assert_eq!(ddg[0].url, "https://docs.rs/tokio/latest/tokio/macro.select.html");
        assert_eq!(ddg[0].title, "select in tokio - Rust");
        assert!(ddg[0].snippet.starts_with("Waits on multiple"));
        assert_eq!((ddg[0].backend.as_str(), ddg[0].position), ("duckduckgo", 1));

        let Outcome::Results(bing) = classify(BackendKind::Bing, 200, BING_RSS) else { panic!() };
        assert_eq!(bing.len(), 3);
        assert_eq!(bing[0].date.as_deref(), Some("2026-12-22"));
        assert_eq!(bing[1].title, "select in tokio - Rust & more");
        assert_eq!(bing[1].snippet, "Learn select today");
        assert_eq!(bing[2].title, "Third");

        let Outcome::Results(mojeek) = classify(BackendKind::Mojeek, 200, MOJEEK_RESULTS) else { panic!() };
        assert_eq!(mojeek.len(), 2);
        assert_eq!(mojeek[0].url, "https://tokio.rs/tokio/tutorial/select");
        assert!(mojeek[0].snippet.contains("select! macro"));
        assert_eq!(mojeek[0].date.as_deref(), Some("2026-11-02"));

        let Outcome::Results(marg) = classify(BackendKind::Marginalia, 200, MARGINALIA) else { panic!() };
        assert_eq!(marg[0].url, "https://users.rust-lang.org/t/tokio-select-futures-composition/126661");

        let atom = r#"<feed><entry><id>http://arxiv.org/abs/2502.05167v1</id><published>2025-02-07T18:00:00Z</published><title>NoLiMa: Long-Context
Evaluation</title><summary>We test long context models.</summary></entry></feed>"#;
        let Outcome::Results(arxiv) = classify(BackendKind::Arxiv, 200, atom) else { panic!() };
        assert_eq!(arxiv[0].title, "NoLiMa: Long-Context Evaluation");
        assert_eq!(arxiv[0].date.as_deref(), Some("2025-02-07"));

        let searx = r#"{"results":[{"url":"https://a.example/x","title":"A","content":"snip","publishedDate":"2026-01-02T00:00:00"}]}"#;
        let Outcome::Results(s) = classify(BackendKind::Searxng, 200, searx) else { panic!() };
        assert_eq!((s[0].snippet.as_str(), s[0].date.as_deref()), ("snip", Some("2026-01-02")));
        let brave = r#"{"web":{"results":[{"url":"https://b.example/","title":"B","description":"<strong>bold</strong> text","page_age":"2026-03-04T05:06:07"}]}}"#;
        let Outcome::Results(b) = classify(BackendKind::Brave, 200, brave) else { panic!() };
        assert_eq!((b[0].snippet.as_str(), b[0].date.as_deref()), ("bold text", Some("2026-03-04")));
        let exa = r#"{"results":[{"url":"https://e.example/","title":"","text":"body"}]}"#;
        let Outcome::Results(e) = classify(BackendKind::Exa, 200, exa) else { panic!() };
        assert_eq!(e[0].title, "https://e.example/");
    }

    #[test]
    fn chain_puts_configured_backends_first() {
        let cfg = ResearchConfig::default();
        assert_eq!(chain(&cfg, false), KEYLESS.to_vec());
        let papers = chain(&cfg, true);
        assert_eq!(papers[1], BackendKind::Arxiv);
        let cfg = ResearchConfig {
            searxng_url: Some("https://s.example".into()),
            brave_key: Some("k".into()),
            backends: Some(vec!["marginalia".into(), "bing".into(), "tavily".into(), "nonsense".into()]),
            ..ResearchConfig::default()
        };
        // Tavily has no key so it is skipped; configured ones lead.
        assert_eq!(
            chain(&cfg, false),
            vec![BackendKind::Searxng, BackendKind::Brave, BackendKind::Marginalia, BackendKind::Bing]
        );
        assert!(looks_paper_query("survey of long context benchmarks") && !looks_paper_query("tokio select"));
        let req = build_request(BackendKind::Marginalia, "tokio select", &ResearchConfig::default());
        assert_eq!(req.url, "https://api.marginalia.nu/public/search/tokio%20select?count=10");
        let req = build_request(BackendKind::Searxng, "a b", &cfg);
        assert_eq!(req.url, "https://s.example/search?q=a+b&format=json");
    }

    #[test]
    fn cooldown_backs_off_with_jitter_and_resets() {
        assert_eq!(cooldown(1, false, 0.5), Duration::from_secs(60));
        assert_eq!(cooldown(2, false, 0.5), Duration::from_secs(120));
        assert_eq!(cooldown(1, true, 0.5), Duration::from_secs(20));
        assert_eq!(cooldown(30, false, 0.5), Duration::from_secs(1800));
        assert_eq!(cooldown(1, false, 0.0), Duration::from_secs(48));
        assert_eq!(cooldown(1, false, 1.0), Duration::from_secs(72));

        let mut health = Health::default();
        let t0 = Instant::now();
        let kind = BackendKind::DuckDuckGo;
        assert!(health.available(kind, t0).is_ok());
        health.record(kind, &Outcome::Blocked("CAPTCHA page".into()), t0, 0.5);
        let (left, reason) = health.available(kind, t0 + Duration::from_secs(10)).unwrap_err();
        assert_eq!((left, reason.as_str()), (Duration::from_secs(50), "CAPTCHA page"));
        assert!(health.available(kind, t0 + Duration::from_secs(61)).is_ok());
        health.record(kind, &Outcome::Blocked("again".into()), t0, 0.5);
        assert!(health.available(kind, t0 + Duration::from_secs(100)).is_err(), "second strike doubles");
        health.record(kind, &Outcome::Results(vec![]), t0, 0.5);
        assert!(health.available(kind, t0).is_ok(), "success resets");
        assert!(health.available(BackendKind::Bing, t0).is_ok(), "per backend");
    }

    #[test]
    fn pacing_spaces_requests_per_backend() {
        let mut health = Health::default();
        let t0 = Instant::now();
        let gap = Duration::from_millis(1500);
        assert_eq!(health.reserve(BackendKind::Bing, t0, gap), Duration::ZERO);
        assert_eq!(health.reserve(BackendKind::Bing, t0, gap), gap);
        assert_eq!(health.reserve(BackendKind::Bing, t0 + Duration::from_millis(500), gap), Duration::from_millis(2500));
        assert_eq!(health.reserve(BackendKind::Mojeek, t0, gap), Duration::ZERO);
        assert_eq!(short_duration(Duration::from_secs(61)), "2m");
        assert_eq!(percent_decode("a%2Fb+c%zz"), "a/b c%zz");
    }
}
