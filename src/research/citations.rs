//! Citation check: a cited URL must have been fetched in this session and a
//! quoted passage must appear in the cached copy of that page. Costs no
//! model calls. Used two ways:
//!
//! - automatically on every report a research subagent returns (the report
//!   gets a "Citation check" footer listing flagged claims), and
//! - on demand through `WebFetch` with `quote`, for the main agent to check
//!   a claim before it relies on it.

use super::cache::{load_page, PageEntry};
use super::{normalize_url, session_root};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

#[derive(Default)]
struct Registry {
    /// root session → normalized URL → normalized URL its page is cached under.
    fetched: HashMap<String, HashMap<String, String>>,
    /// root session → URLs returned by searches.
    seen: HashMap<String, HashSet<String>>,
}

fn registry() -> &'static Mutex<Registry> {
    static REG: OnceLock<Mutex<Registry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(Registry::default()))
}

/// Record that `url` (and the URL it ended at) was read in this session; its
/// text is cached under `cache_url`.
pub fn record_fetch(session_id: &str, url: &str, final_url: &str, cache_url: &str) {
    let mut reg = registry().lock().unwrap_or_else(|p| p.into_inner());
    let map = reg.fetched.entry(session_root(session_id).to_string()).or_default();
    let cache = normalize_url(cache_url);
    map.insert(normalize_url(url), cache.clone());
    map.insert(normalize_url(final_url), cache);
}

/// Record URLs a search returned (cited but never fetched is worth naming).
pub fn record_seen<'a>(session_id: &str, urls: impl IntoIterator<Item = &'a str>) {
    let mut reg = registry().lock().unwrap_or_else(|p| p.into_inner());
    let set = reg.seen.entry(session_root(session_id).to_string()).or_default();
    set.extend(urls.into_iter().map(normalize_url));
}

/// The cached page for a URL fetched in this session.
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

fn was_seen(session_id: &str, url: &str) -> bool {
    let reg = registry().lock().unwrap_or_else(|p| p.into_inner());
    reg.seen.get(session_root(session_id)).map(|s| s.contains(&normalize_url(url))).unwrap_or(false)
}

/// Lowercase words only: markup, punctuation, quote styles and line breaks
/// don't decide a match.
pub fn normalize_for_match(text: &str) -> String {
    static LINK: OnceLock<Regex> = OnceLock::new();
    let link = LINK.get_or_init(|| Regex::new(r"\]\([^)\s]*\)").unwrap());
    let text = link.replace_all(text, " ");
    let mut out = String::with_capacity(text.len());
    let mut space = true;
    for c in text.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
            space = false;
        } else if !space {
            out.push(' ');
            space = true;
        }
    }
    out.trim_end().to_string()
}

/// Whether `quote` appears in `text`. An ellipsis splits the quote into
/// parts that must appear in order.
pub fn quote_in_text(quote: &str, text: &str) -> bool {
    let haystack = normalize_for_match(text);
    let parts: Vec<String> = quote
        .split("[...]")
        .flat_map(|p| p.split("..."))
        .flat_map(|p| p.split('…'))
        .map(normalize_for_match)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return false;
    }
    let mut from = 0usize;
    for part in parts {
        match haystack[from..].find(&part) {
            Some(pos) => from += pos + part.len(),
            None => return false,
        }
    }
    true
}

#[derive(Debug, Clone, PartialEq)]
pub struct Citation {
    pub urls: Vec<String>,
    pub quote: Option<String>,
}

/// Citations in a report: every URL, and every quoted passage (12+ chars in
/// straight or curly double quotes) paired with the URLs on its line.
pub fn extract_citations(report: &str) -> Vec<Citation> {
    static URL: OnceLock<Regex> = OnceLock::new();
    static QUOTE: OnceLock<Regex> = OnceLock::new();
    let url_re = URL.get_or_init(|| Regex::new(r#"https?://[^\s<>"'`\)\]]+"#).unwrap());
    let quote_re = QUOTE.get_or_init(|| Regex::new(r#""([^"\n]{12,600})"|“([^”\n]{12,600})”"#).unwrap());
    let mut out: Vec<Citation> = Vec::new();
    let mut url_only: HashSet<String> = HashSet::new();
    for line in report.lines() {
        let urls: Vec<String> = url_re
            .find_iter(line)
            .map(|m| m.as_str().trim_end_matches(['.', ',', ';', ':', '!', '?']).to_string())
            .collect();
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
                    out.push(Citation { urls: vec![url], quote: None });
                }
            }
        } else {
            for quote in quotes {
                out.push(Citation { urls: urls.clone(), quote: Some(quote) });
            }
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// The quote is in the fetched page.
    Verified,
    /// The URL was fetched; there is no quote to check.
    Fetched,
    /// Not fetched this session; `seen` if a search returned it.
    NotFetched { seen: bool },
    /// Fetched, but the quote isn't in the page.
    QuoteNotFound,
}

/// Check citations given `page(url)` (cached text of a page fetched this
/// session) and `seen(url)` (a search returned it).
pub fn check(
    citations: &[Citation],
    page: impl Fn(&str) -> Option<String>,
    seen: impl Fn(&str) -> bool,
) -> Vec<(Citation, Verdict)> {
    citations
        .iter()
        .map(|c| {
            let pages: Vec<String> = c.urls.iter().filter_map(|u| page(u)).collect();
            let verdict = if pages.is_empty() {
                Verdict::NotFetched { seen: c.urls.iter().any(|u| seen(u)) }
            } else {
                match &c.quote {
                    None => Verdict::Fetched,
                    Some(q) if pages.iter().any(|p| quote_in_text(q, p)) => Verdict::Verified,
                    Some(_) => Verdict::QuoteNotFound,
                }
            };
            (c.clone(), verdict)
        })
        .collect()
}

fn page_text(entry: &PageEntry) -> String {
    match &entry.full_text {
        Some(full) => format!("{}\n\n{full}", entry.text),
        None => entry.text.clone(),
    }
}

/// Check a report against this session's fetches.
pub fn check_report(report: &str, session_id: &str, cache_root: &Path) -> Vec<(Citation, Verdict)> {
    let citations = extract_citations(report);
    check(
        &citations,
        |u| fetched_page(session_id, u, cache_root).map(|e| page_text(&e)),
        |u| was_seen(session_id, u),
    )
}

/// One-line verdict for WebFetch's verify mode.
pub fn verify_one(url: &str, quote: &str, session_id: &str, cache_root: &Path) -> (bool, String) {
    let Some(entry) = fetched_page(session_id, url, cache_root) else {
        let seen = was_seen(session_id, url);
        return (
            false,
            format!(
                "Not verified: {url} was not fetched in this session{}. WebFetch it first, then check the quote again.",
                if seen { " (it was only seen in search results)" } else { "" }
            ),
        );
    };
    if quote.trim().is_empty() {
        return (true, format!("Fetched in this session: {url} (fetched {}).", entry.fetched_at));
    }
    if quote_in_text(quote, &page_text(&entry)) {
        (true, format!("Verified: the quote appears in {url} (fetched {}).", entry.fetched_at))
    } else {
        (
            false,
            format!(
                "Not verified: the quote does not appear in the cached copy of {url} (fetched {}). Quote the page verbatim, or drop the claim.",
                entry.fetched_at
            ),
        )
    }
}

/// The footer appended to a research report; empty when it cites nothing.
pub fn footer(results: &[(Citation, Verdict)]) -> String {
    if results.is_empty() {
        return String::new();
    }
    let urls: HashSet<String> = results.iter().flat_map(|(c, _)| c.urls.iter().map(|u| normalize_url(u))).collect();
    let quotes = results.iter().filter(|(c, _)| c.quote.is_some()).count();
    let verified = results.iter().filter(|(_, v)| *v == Verdict::Verified).count();
    let mut flagged: Vec<String> = Vec::new();
    let mut flagged_urls: HashSet<String> = HashSet::new();
    for (c, v) in results {
        let url = c.urls.first().cloned().unwrap_or_default();
        match v {
            Verdict::NotFetched { seen } => {
                if flagged_urls.insert(normalize_url(&url)) {
                    flagged.push(format!(
                        "- {url}: not fetched this session{}",
                        if *seen { " (only seen in search results)" } else { " (possibly invented)" }
                    ));
                }
            }
            Verdict::QuoteNotFound => {
                let q = super::shorten(c.quote.as_deref().unwrap_or(""), 90);
                flagged.push(format!("- {url}: quote not found in the fetched page: \"{q}\""));
            }
            _ => {}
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
    fn extracts_quotes_and_urls_per_line() {
        let report = "Summary\n- select! cancels the others — \"cancelling the remaining branches\" — https://docs.rs/tokio/latest/tokio/macro.select.html.\n- Made-up claim “this API was removed in 2025” (https://example.com/fake)\n\nSources\n1. Tokio docs — https://docs.rs/tokio/latest/tokio/macro.select.html\n2. https://tokio.rs/tutorial";
        let cites = extract_citations(report);
        assert_eq!(cites.len(), 4, "{cites:?}");
        assert_eq!(cites[0].quote.as_deref(), Some("cancelling the remaining branches"));
        assert_eq!(cites[0].urls, vec!["https://docs.rs/tokio/latest/tokio/macro.select.html"]);
        assert_eq!(cites[1].urls, vec!["https://example.com/fake"]);
        assert_eq!(cites[2].quote, None);
        assert_eq!(cites[3].urls, vec!["https://tokio.rs/tutorial"]);
    }

    #[test]
    fn check_flags_unfetched_and_misquoted() {
        let report = "- \"cancelling the remaining branches\" https://docs.rs/select\n- \"branches are run in sequence order\" https://docs.rs/select\n- \"some invented fact here\" https://example.com/fake\n- https://seen.example/only\n- https://docs.rs/select";
        let results = check(
            &extract_citations(report),
            |u| (normalize_url(u) == "https://docs.rs/select").then(|| PAGE.to_string()),
            |u| u.contains("seen.example"),
        );
        let verdicts: Vec<Verdict> = results.iter().map(|(_, v)| v.clone()).collect();
        assert_eq!(
            verdicts,
            vec![
                Verdict::Verified,
                Verdict::QuoteNotFound,
                Verdict::NotFetched { seen: false },
                Verdict::NotFetched { seen: true },
                Verdict::Fetched,
            ]
        );
        let text = footer(&results);
        assert!(text.starts_with("Citation check: 3 sources cited; 1 of 3 quotes found"), "{text}");
        assert!(text.contains("https://example.com/fake: not fetched this session (possibly invented)"));
        assert!(text.contains("https://seen.example/only: not fetched this session (only seen in search results)"));
        assert!(text.contains("quote not found in the fetched page: \"branches are run in sequence order\""));
        assert_eq!(footer(&[]), "");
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
            title: None,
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
        let (ok, msg) = verify_one("https://docs.rs/select", "the last branch", sid, root);
        assert!(!ok && msg.contains("does not appear"), "{msg}");
        record_seen(sid, ["https://seen.example/x"]);
        assert!(verify_one("https://seen.example/x", "", sid, root).1.contains("only seen in search results"));
        let results = check_report("\"first branch completes\" https://docs.rs/select", sid, root);
        assert_eq!(results[0].1, Verdict::Verified);
    }
}
