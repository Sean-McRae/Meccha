//! Merge, deduplicate and rank search results from several backends,
//! deterministically: reciprocal-rank fusion (so a URL several backends
//! return rises), source-quality weights (first-party docs, registries,
//! project repos, standards and papers up; content farms down) and a small
//! title-match bonus. Ties break on the URL.

use super::{host_of, query_terms, url_identity, ResearchConfig};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub title: String,
    pub url: String,
    pub snippet: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    pub backend: String,
    /// 1-based position in that backend's list.
    pub position: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ranked {
    pub title: String,
    pub url: String,
    pub snippet: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    pub backends: Vec<String>,
    pub score: f64,
}

/// Registries, standards bodies, language docs and paper archives.
const FIRST_PARTY: &[&str] = &[
    "docs.rs", "crates.io", "doc.rust-lang.org", "rust-lang.org", "pypi.org", "docs.python.org", "python.org",
    "npmjs.com", "nodejs.org", "pkg.go.dev", "go.dev", "rfc-editor.org", "datatracker.ietf.org", "ietf.org",
    "w3.org", "whatwg.org", "arxiv.org", "developer.mozilla.org", "readthedocs.io", "readthedocs.org",
    "docs.github.com", "man7.org", "cppreference.com", "kernel.org", "learn.microsoft.com", "developer.apple.com",
    "postgresql.org", "sqlite.org", "docs.oracle.com", "openjdk.org", "kotlinlang.org", "swift.org", "ruby-doc.org",
    "rubygems.org", "hex.pm", "hexdocs.pm", "cran.r-project.org", "nuget.org", "packagist.org", "maven.apache.org",
    "docs.docker.com", "kubernetes.io", "nvd.nist.gov", "cve.org", "acm.org", "ieee.org", "nature.com",
    "openreview.net", "aclanthology.org", "semanticscholar.org",
];

/// Scraper and SEO sites that mostly repackage other sources.
const CONTENT_FARMS: &[&str] = &[
    "codegrepper.com", "copyprogramming.com", "folkstalk.com", "devhubby.com", "appsloveworld.com", "educba.com",
    "javatpoint.com", "tutorialspoint.com", "w3resource.com", "includehelp.com", "simplilearn.com", "guru99.com",
    "techgeekbuzz.com", "programmerah.com", "stackoom.com", "newbedev.com", "githubhelp.com", "issuehint.com",
    "exchangetuts.com", "thecoderscamp.com", "stackovergo.com", "qastack.com", "codersera.com", "itsmycode.com",
    "geeksforgeeks.org", "w3schools.com", "libhunt.com", "kknews.cc", "pythonrepo.com", "awesomeopensource.com",
];

fn matches_domain(host: &str, domain: &str) -> bool {
    let domain = domain.trim().trim_start_matches('.').to_ascii_lowercase();
    !domain.is_empty() && (host == domain || host.ends_with(&format!(".{domain}")))
}

/// Source-quality weight of a URL for a query (1.0 = neutral).
pub fn source_weight(url: &str, query: &str, cfg: &ResearchConfig) -> f64 {
    let host = host_of(url);
    let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
    if cfg.penalize_domains.iter().any(|d| matches_domain(&host, d)) || CONTENT_FARMS.iter().any(|d| matches_domain(&host, d)) {
        return 0.45;
    }
    if cfg.boost_domains.iter().any(|d| matches_domain(&host, d)) || FIRST_PARTY.iter().any(|d| matches_domain(&host, d)) {
        return 1.5;
    }
    let path = url.split_once(&host).map(|(_, p)| p).unwrap_or("");
    let segments: Vec<&str> = path.split(['?', '#']).next().unwrap_or("").split('/').filter(|s| !s.is_empty()).collect();
    // A project repository (owner/repo), not GitHub's own pages.
    if matches!(host.as_str(), "github.com" | "gitlab.com" | "codeberg.org" | "sr.ht" | "git.sr.ht") {
        let reserved = ["topics", "marketplace", "search", "explore", "trending", "collections", "sponsors", "orgs", "features"];
        if segments.len() >= 2 && !reserved.contains(&segments[0]) {
            return 1.4;
        }
        return 1.0;
    }
    // The project's own site: a query word is the site's name (tokio.rs).
    let terms = query_terms(query);
    let labels: Vec<&str> = host.split('.').collect();
    let name = if labels.len() >= 2 { labels[labels.len() - 2] } else { host.as_str() };
    if name.len() >= 3 && terms.iter().any(|t| t == name) {
        return 1.4;
    }
    // Official documentation by shape.
    let first = labels.first().copied().unwrap_or("");
    if matches!(first, "docs" | "doc" | "developer" | "developers" | "devdocs" | "api" | "reference")
        || segments.first().map(|s| matches!(*s, "docs" | "doc" | "documentation" | "reference" | "manual" | "api")).unwrap_or(false)
    {
        return 1.3;
    }
    if host.ends_with("wikipedia.org") || host.ends_with("stackoverflow.com") || host.ends_with("stackexchange.com") {
        return 1.1;
    }
    1.0
}

/// Merge per-backend lists into one ranked, deduplicated list.
pub fn merge_rank(lists: &[Vec<SearchHit>], query: &str, cfg: &ResearchConfig) -> Vec<Ranked> {
    const K: f64 = 10.0;
    let mut merged: Vec<(String, Ranked, f64)> = Vec::new(); // (identity, item, fused)
    for list in lists {
        for hit in list {
            let id = url_identity(&hit.url);
            let fused = 1.0 / (K + hit.position.max(1) as f64);
            match merged.iter_mut().find(|(i, _, _)| *i == id) {
                Some((_, item, score)) => {
                    if !item.backends.contains(&hit.backend) {
                        item.backends.push(hit.backend.clone());
                        *score += fused;
                    }
                    if hit.snippet.len() > item.snippet.len() {
                        item.snippet = hit.snippet.clone();
                    }
                    if item.date.is_none() {
                        item.date = hit.date.clone();
                    }
                    // Prefer an https URL for the same page.
                    if item.url.starts_with("http://") && hit.url.starts_with("https://") {
                        item.url = hit.url.clone();
                    }
                }
                None => merged.push((
                    id,
                    Ranked {
                        title: hit.title.clone(),
                        url: hit.url.clone(),
                        snippet: hit.snippet.clone(),
                        date: hit.date.clone(),
                        backends: vec![hit.backend.clone()],
                        score: 0.0,
                    },
                    fused,
                )),
            }
        }
    }
    let terms = query_terms(query);
    let mut out: Vec<Ranked> = merged
        .into_iter()
        .map(|(_, mut item, fused)| {
            let title = item.title.to_lowercase();
            let words: Vec<&String> = terms.iter().filter(|t| !t.starts_with("site:") && !t.starts_with('-')).collect();
            let hits = words.iter().filter(|t| title.contains(t.as_str())).count();
            let coverage = if words.is_empty() { 0.0 } else { hits as f64 / words.len() as f64 };
            // A result that mentions no query word anywhere is likely an
            // engine's loose match (a namesake, a misspelling).
            let text = format!("{title} {} {}", item.snippet.to_lowercase(), item.url.to_lowercase());
            let unrelated = !words.is_empty() && !words.iter().any(|t| text.contains(t.as_str()));
            let relevance = if unrelated { 0.5 } else { 1.0 };
            let score = fused * source_weight(&item.url, query, cfg) * relevance + 0.02 * coverage;
            item.score = (score * 1e6).round() / 1e6;
            item
        })
        .collect();
    out.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.url.cmp(&b.url)));
    out
}

/// Keep results whose host matches `allowed` (if any) and not `blocked`.
pub fn apply_domain_filters(results: Vec<Ranked>, allowed: &[String], blocked: &[String]) -> Vec<Ranked> {
    results
        .into_iter()
        .filter(|r| {
            let host = host_of(&r.url);
            if blocked.iter().any(|d| matches_domain(&host, d)) {
                return false;
            }
            allowed.is_empty() || allowed.iter().any(|d| matches_domain(&host, d))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(url: &str, backend: &str, position: usize) -> SearchHit {
        SearchHit {
            title: format!("Title of {url}"),
            url: url.to_string(),
            snippet: String::new(),
            date: None,
            backend: backend.to_string(),
            position,
        }
    }

    #[test]
    fn recurrence_and_first_party_rank_up_farms_down() {
        let cfg = ResearchConfig::default();
        let bing = vec![
            hit("https://www.geeksforgeeks.org/tokio-select", "bing", 1),
            hit("https://blog.example.com/tokio-select", "bing", 2),
            hit("https://docs.rs/tokio/latest/tokio/macro.select.html", "bing", 3),
        ];
        let marg = vec![
            hit("http://blog.example.com/tokio-select/", "marginalia", 1),
            hit("https://github.com/tokio-rs/tokio", "marginalia", 2),
        ];
        let ranked = merge_rank(&[bing.clone(), marg.clone()], "tokio select", &cfg);
        assert_eq!(ranked.len(), 4, "the blog post appears once");
        // Two backends agreeing beats one; first party beats a farm.
        assert_eq!(ranked[0].url, "https://blog.example.com/tokio-select", "https kept");
        assert_eq!(ranked[0].backends, vec!["bing", "marginalia"]);
        assert_eq!(ranked[1].url, "https://docs.rs/tokio/latest/tokio/macro.select.html");
        assert_eq!(ranked[2].url, "https://github.com/tokio-rs/tokio");
        assert_eq!(ranked.last().unwrap().url, "https://www.geeksforgeeks.org/tokio-select", "farm last despite rank 1");
        // Deterministic: same input, same order.
        assert_eq!(ranked, merge_rank(&[bing, marg], "tokio select", &cfg));
    }

    #[test]
    fn results_mentioning_no_query_word_sink() {
        let cfg = ResearchConfig::default();
        let mut tokyo = hit("https://en.wikipedia.org/wiki/Tokyo", "bing", 1);
        tokyo.title = "Tokyo - Wikipedia".into();
        let mut select = hit("https://blog.example.com/a", "bing", 3);
        select.title = "Using select with tokio".into();
        let ranked = merge_rank(&[vec![tokyo, select]], "tokio select", &cfg);
        assert_eq!(ranked[0].url, "https://blog.example.com/a");
    }

    #[test]
    fn source_weights() {
        let cfg = ResearchConfig { boost_domains: vec!["wiki.corp".into()], ..ResearchConfig::default() };
        let w = |u: &str| source_weight(u, "tokio select macro", &cfg);
        assert_eq!(w("https://docs.rs/tokio"), 1.5);
        assert_eq!(w("https://pypi.org/project/x"), 1.5);
        assert_eq!(w("https://www.rfc-editor.org/rfc/rfc9110"), 1.5);
        assert_eq!(w("https://github.com/tokio-rs/tokio"), 1.4);
        assert_eq!(w("https://github.com/topics/async"), 1.0);
        assert_eq!(w("https://tokio.rs/tokio/tutorial"), 1.4);
        assert_eq!(w("https://docs.example.com/x"), 1.3);
        assert_eq!(w("https://example.com/docs/x"), 1.3);
        assert_eq!(w("https://wiki.corp/page"), 1.5);
        assert_eq!(w("https://www.tutorialspoint.com/x"), 0.45);
        assert_eq!(w("https://random.example/x"), 1.0);
    }

    #[test]
    fn domain_filters_apply() {
        let cfg = ResearchConfig::default();
        let ranked = merge_rank(&[vec![hit("https://docs.rs/foo", "bing", 1), hit("https://example.com/bar", "bing", 2)]], "x", &cfg);
        let filtered = apply_domain_filters(ranked.clone(), &[], &["example.com".to_string()]);
        assert_eq!(filtered.len(), 1);
        assert!(filtered[0].url.contains("docs.rs"));
        let filtered = apply_domain_filters(ranked, &["example.com".to_string()], &[]);
        assert_eq!(filtered.len(), 1);
        assert!(filtered[0].url.contains("example.com"));
    }
}
