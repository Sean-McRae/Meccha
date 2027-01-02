//! Merge, deduplicate and rank search results from several backends,
//! deterministically: reciprocal-rank fusion (so a URL several backends
//! return rises), how much of the query a result covers, source-quality
//! weights (first-party docs, registries, project repos, standards, papers,
//! public bodies and universities up; content farms and bare home pages
//! down) and a small title-match bonus. Ties break on the URL.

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

impl SearchHit {
    /// Everything known about the result, lowercased, for term matching.
    pub fn text(&self) -> String {
        format!("{}\n{}\n{}", self.title, self.snippet, self.url).to_lowercase()
    }
}

/// The distinct words of a query a page on its topic would use. Scripts
/// written without spaces are cut into pairs of characters.
pub fn content_terms(query: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for term in query_terms(query) {
        let chars: Vec<char> = term.chars().collect();
        let pieces = if chars.len() > 2 && chars.iter().any(|c| matches!(*c as u32, 0x0E00..=0x0EFF | 0x3040..=0x30FF | 0x3400..=0x9FFF)) {
            chars.windows(2).map(|w| w.iter().collect()).collect()
        } else {
            vec![term]
        };
        for piece in pieces {
            if !out.contains(&piece) {
                out.push(piece);
            }
        }
    }
    out
}

/// In small letters and without their marks: Pokémon and Pokemon, Métro and
/// metro are one word to whoever writes them down.
pub fn plain(text: &str) -> String {
    const MARKED: [(&str, char); 13] = [("àáâãäåāăą", 'a'), ("çćč", 'c'), ("ďđ", 'd'), ("èéêëēėęě", 'e'), ("ğ", 'g'), ("ìíîïīı", 'i'), ("ł", 'l'), ("ñńň", 'n'), ("òóôõöøōő", 'o'), ("ř", 'r'), ("śşšș", 's'), ("ùúûüūůű", 'u'), ("ýÿ", 'y')];
    let lower = text.to_lowercase();
    if lower.is_ascii() {
        return lower;
    }
    // A mark may also stand as a letter of its own after the one it is on.
    lower.chars().filter(|c| !('\u{300}'..='\u{36f}').contains(c)).map(|c| MARKED.iter().find(|(all, _)| all.contains(c)).map_or(c, |(_, bare)| *bare)).collect()
}

/// `text` (lowercase) has `term`, also without a common English ending, or
/// all parts of a compound such as `tokio::select`.
fn has_term(text: &str, term: &str) -> bool {
    let stem = ["ing", "ed", "es", "s"].iter().find_map(|end| term.strip_suffix(end).filter(|s| s.chars().count() >= 4)).unwrap_or(term);
    if text.contains(stem) {
        return true;
    }
    let parts: Vec<&str> = term.split(|c: char| !c.is_alphanumeric()).filter(|p| !p.is_empty()).collect();
    parts.len() > 1 && parts.iter().all(|p| text.contains(p))
}

/// Share of `terms` that `text` (lowercase) has; 1.0 without terms.
pub fn coverage(text: &str, terms: &[String]) -> f64 {
    if terms.is_empty() {
        return 1.0;
    }
    terms.iter().filter(|t| has_term(text, t)).count() as f64 / terms.len() as f64
}

/// Whether two words are one word but for its ending: measure, measured.
fn same_word(a: &str, b: &str) -> bool {
    const ENDINGS: &[&str] = &["", "s", "es", "e", "ed", "d", "ing", "er", "ers", "r", "rs", "ion", "ions", "al", "ly", "y", "ies", "ive", "ment", "n", "en"];
    let shared: usize = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).map(|(x, _)| x.len_utf8()).sum();
    let (left, right) = (&a[shared..], &b[shared..]);
    let long = a[..shared].chars().count();
    left == right || long >= if left.is_empty() || right.is_empty() { 3 } else { 5 } && ENDINGS.contains(&left) && ENDINGS.contains(&right)
}

/// How much of `terms` a text has as words of its own; half for one that a
/// longer word begins or ends with (Handhobel for Hobel). Letters that only
/// happen to stand in another word (iron in environment) are nothing.
fn words_of(text: &str, terms: &[String]) -> f64 {
    if terms.is_empty() {
        return 1.0;
    }
    let text = text.to_lowercase();
    let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let part = |part: &str| {
        // Written without spaces, a word stands anywhere.
        if part.chars().any(|c| matches!(c as u32, 0x0E00..=0x0EFF | 0x3040..=0x30FF | 0x3400..=0x9FFF)) {
            return if text.contains(part) { 1.0 } else { 0.0 };
        }
        let within = |w: &&str| part.chars().count() >= 4 && (w.starts_with(part) || w.ends_with(part));
        if words.iter().any(|w| same_word(w, part)) { 1.0 } else if words.iter().any(within) { 0.5 } else { 0.0 }
    };
    let one = |term: &String| term.split(|c: char| !c.is_alphanumeric()).filter(|p| !p.is_empty()).map(part).fold(1.0, f64::min);
    terms.iter().map(one).sum::<f64>() / terms.len() as f64
}

/// How well a result fits a question, from 0 to 1, whatever place it is
/// from: what its title says, and its title with the best passage of its
/// text. A long text has most words somewhere; one passage must have them.
pub fn fit(hit: &SearchHit, terms: &[String]) -> f64 {
    let passage = best_passage(&hit.snippet, terms, SNIPPET);
    (words_of(&hit.title, terms) + words_of(&format!("{}\n{passage}", hit.title), terms)) / 2.0
}

/// Whether a query names what a title says: "Water rocket" in a question
/// of ten words about its nozzle. One word alone is not enough of a name.
pub fn is_named_in(title: &str, query: &str) -> bool {
    let words = content_terms(title);
    words.len() > 1 && coverage(&query.to_lowercase(), &words) > 0.6
}

/// A site's front page (possibly per language), not a page about something.
pub fn is_home(url: &str) -> bool {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let path = rest.split_once('/').map(|(_, p)| p).unwrap_or("");
    let (path, query) = path.split(['#']).next().unwrap_or("").split_once('?').unwrap_or((path, ""));
    let locale = |s: &str| {
        let mut parts = s.split(['-', '_']);
        s.len() <= 5 && parts.clone().count() <= 2 && parts.all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_alphabetic()))
    };
    query.is_empty() && path.split('/').filter(|s| !s.is_empty()).all(|s| locale(s) || s.starts_with("index.") || s == "home")
}

/// Results covering more than this share of the query's words are on topic.
/// Measured: engines that understood a query reach 0.44 and up, one that
/// answers its first word only stays at 0.4 and below.
const ON_TOPIC: f64 = 0.4;

/// Whether an engine understood the query: one of its first results is a
/// page (for a query of three words or more, not a home page) that covers
/// enough of it. An engine that answers with the home pages of a word in
/// the query is not.
pub fn on_topic(hits: &[SearchHit], terms: &[String]) -> bool {
    hits.iter().take(5).any(|h| (terms.len() <= 2 || !is_home(&h.url)) && coverage(&h.text(), terms) > ON_TOPIC)
}

/// The passage of an excerpt that has most of the query's words.
pub fn best_passage(text: &str, terms: &[String], max: usize) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let full = words.join(" ");
    if full.chars().count() <= max {
        return full;
    }
    // Passages start at the text's start and where a sentence or block does.
    let starts = (0..words.len()).filter(|i| *i == 0 || words[i - 1].ends_with(['.', '!', '?', '…', '。']) || words[*i].starts_with('#'));
    // Of equal passages the first, moved on past a lead-in that adds nothing.
    let (mut best, mut best_end) = ((0, 0), 0);
    for start in starts {
        let mut len = 0;
        let passage: Vec<&str> = words[start..].iter().copied().take_while(|w| { len += w.chars().count() + 1; len <= max + 1 }).collect();
        let end = start + passage.len();
        let passage = passage.join(" ").to_lowercase();
        // A number the query names is usually what it is about.
        let weight = |t: &String| if t.chars().any(|c| c.is_ascii_digit()) { 2 } else { 1 };
        let score: usize = terms.iter().filter(|t| has_term(&passage, t)).map(weight).sum();
        if score > best.0 || (score > 0 && score == best.0 && start < best_end) {
            if score > best.0 {
                best_end = end;
            }
            best = (score, start);
        }
    }
    let passage = super::shorten(&words[best.1..].join(" "), if best.1 > 0 { max - 1 } else { max });
    if best.1 > 0 { format!("…{passage}") } else { passage }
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
    let terms = query_terms(query);
    // A front page answers a name, not a question.
    if is_home(url) && terms.len() > 2 {
        return 0.7;
    }
    // The project's own site: a query word is the site's name (tokio.rs).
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
    // Governments, universities and treaty bodies, by their reserved names.
    let country = labels.last().map(|l| l.len() == 2).unwrap_or(false);
    let public = |l: &str| matches!(l, "gov" | "edu" | "mil" | "int");
    let public_abroad = |l: &str| public(l) || matches!(l, "gob" | "gouv" | "govt" | "go" | "gub" | "ac");
    if labels.last().map(|l| public(l)).unwrap_or(false) || (country && labels.len() >= 3 && public_abroad(name)) {
        return 1.25;
    }
    if host.ends_with("wikipedia.org") || host.ends_with("stackoverflow.com") || host.ends_with("stackexchange.com") {
        return 1.1;
    }
    1.0
}

/// Chars of the passage a result is judged by.
const SNIPPET: usize = 320;

/// Chars of a result's text the model sees: most of what the services send of
/// the first pages, for a list that ends after two thirds costs another search
/// or a fetch, and that is a whole step.
fn shown_of(place: usize) -> usize {
    match place {
        0..=2 => 1_500,
        3..=7 => 700,
        _ => SNIPPET,
    }
}

/// The position of a result that does not fit: behind every one that does,
/// whatever its site is worth.
pub const LAST: usize = 1_000;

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
                    if !hit.snippet.is_empty() && item.snippet != hit.snippet {
                        item.snippet = format!("{} {}", item.snippet, hit.snippet).trim().to_string();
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
    let terms = content_terms(query);
    let mut out: Vec<Ranked> = merged
        .into_iter()
        .map(|(_, mut item, fused)| {
            let in_title = coverage(&item.title.to_lowercase(), &terms);
            let covered = coverage(&format!("{}\n{}\n{}", item.title, item.snippet, item.url).to_lowercase(), &terms);
            // A result that covers little of the query is likely an engine's
            // loose match (a namesake, a home page, a misspelling).
            let relevance = 0.4 + 0.6 * (covered / 0.6).min(1.0);
            let last = fused * (K + LAST as f64) < 5.0;
            let score = if last { fused * relevance } else { fused * source_weight(&item.url, query, cfg) * relevance + 0.02 * if terms.is_empty() { 0.0 } else { in_title } };
            item.score = (score * 1e6).round() / 1e6;
            item
        })
        .collect();
    out.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.url.cmp(&b.url)));
    for (place, item) in out.iter_mut().enumerate() {
        item.snippet = best_passage(&item.snippet, &terms, shown_of(place));
    }
    out
}

/// Whether a URL's host matches `allowed` (if any) and not `blocked`.
pub fn admits(url: &str, allowed: &[String], blocked: &[String]) -> bool {
    let host = host_of(url);
    !blocked.iter().any(|d| matches_domain(&host, d)) && (allowed.is_empty() || allowed.iter().any(|d| matches_domain(&host, d)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_on_letters_make_no_other_word() {
        assert_eq!(plain("Pokémon Métro ZÜRICH e\u{301}t\u{e9} 東京 ß"), "pokemon metro zurich ete 東京 ß");
    }

    #[test]
    fn a_result_fits_by_its_own_words_in_any_field_and_language() {
        let result = |title: &str, snippet: &str| SearchHit { title: title.into(), snippet: snippet.into(), ..hit("https://a.example/x", "place", 1) };
        let best = |query: &str, good: SearchHit, bad: SearchHit| {
            let terms = content_terms(query);
            let (good, bad) = (fit(&good, &terms), fit(&bad, &terms));
            assert!(good > bad + 0.2, "{query}: {good} {bad}");
        };
        best("how to sharpen a hand plane iron", result("Sharpening and Setting the Bench Plane", "How he sharpens the iron of a hand plane."), result("someone/ApexPlanet_Task", "Sharpening my skills through hands-on tasks in this environment."));
        best("roman aqueduct slope how measured", result("The Engineering of Roman Aqueducts", "How the slope was measured."), result("Star Cluster Science with the Roman Space Telescope", "We measure clusters."));
        best("Hobel schärfen Winkel", result("Handhobel richtig schärfen", "Der Winkel der Schneide."), result("Winkelmesser", "Eine App."));
        best("豆腐の作り方", result("豆腐の作り方", ""), result("料理", "写真"));
        // Every word of the question, but pages apart.
        let far = format!("sourdough. {} starter. {} acetone.", "Other talk. ".repeat(60), "Other talk. ".repeat(60));
        assert!(fit(&result("A film script", &far), &content_terms("sourdough starter acetone")) <= 0.25);
    }

    #[test]
    fn a_short_title_counts_when_the_query_names_it() {
        let query = "water rocket nozzle diameter smaller than bottle neck thrust effect";
        assert!(is_named_in("Water rocket", query) && is_named_in("Rocket engine nozzle", query));
        assert!(!is_named_in("Bottle", query) && !is_named_in("Launch vehicle design process", query));
    }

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
    fn public_bodies_rank_up_and_home_pages_down_by_shape() {
        let w = |u: &str| source_weight(u, "drone night flight rules", &ResearchConfig::default());
        for url in ["https://www.faa.gov/uas/x", "https://www.legislation.gov.uk/ukpga/x", "https://x.ac.jp/paper", "https://law.example.edu/a", "https://www.who.int/a"] {
            assert_eq!(w(url), 1.25, "{url}");
        }
        assert_eq!(w("https://ac.me/x"), 1.0);
        assert_eq!(w("https://drone.example/en-us/"), 0.7);
        assert!(is_home("https://a.example/en/index.html") && is_home("https://a.example") && !is_home("https://a.example/?p=12") && !is_home("https://a.example/golang"));
    }

    #[test]
    fn an_answer_to_one_word_of_the_query_is_off_topic() {
        let terms = content_terms("snow globe glass dispersion caustics techniques");
        let of = |title: &str, url: &str| SearchHit { title: title.into(), ..hit(url, "x", 1) };
        let first_word = vec![of("Snow - Wikipedia", "https://en.wikipedia.org/wiki/Snow"), of("Snow reports", "https://snow.example/reports")];
        assert!(!on_topic(&first_word, &terms));
        let mut found = first_word.clone();
        found.push(of("Rendering a snow globe: glass caustics", "https://b.example/snow-globe"));
        assert!(on_topic(&found, &terms));
        // A home page that repeats the words still answers nothing...
        assert!(!on_topic(&[of("Snow globe glass caustics dispersion", "https://c.example/")], &terms));
        // ...unless the query is just a name.
        assert!(on_topic(&[of("Tokio", "https://tokio.rs/")], &content_terms("tokio")));
        assert_eq!(coverage("a technique for glass", &content_terms("glass techniques")), 1.0);
        assert_eq!(content_terms("日本語文法"), vec!["日本", "本語", "語文", "文法"]);
        assert_eq!(coverage("select in tokio", &content_terms("tokio::select")), 1.0);
    }

    #[test]
    fn snippets_show_the_passage_that_answers() {
        let filler = "This paragraph is about something else entirely. ".repeat(20);
        let text = format!("{filler}Bake the loaf at 230 C for forty minutes. {filler}");
        let shown = best_passage(&text, &content_terms("loaf bake temperature minutes"), 120);
        assert!(shown.starts_with("…Bake the loaf at 230 C for forty minutes."), "{shown}");
        assert!(shown.chars().count() <= 120, "{}", shown.chars().count());
        assert_eq!(best_passage("short", &content_terms("x"), 120), "short");
    }

    #[test]
    fn the_first_results_bring_what_their_pages_say() {
        let names: String = (1..=60).map(|i| format!("| {i} | sign{i:02} | ")).collect();
        let list: Vec<SearchHit> = (1..=9).map(|n| SearchHit { snippet: format!("The day signs in order: {names}"), ..hit(&format!("https://a{n}.example/day-signs"), "x", n) }).collect();
        let ranked = merge_rank(&[list], "day signs order", &ResearchConfig::default());
        assert!(ranked[0].snippet.ends_with("sign60 |"), "the list is there to its end: {}", ranked[0].snippet);
        let long = |place: usize| ranked[place].snippet.chars().count();
        assert!(long(2) > long(3) && long(3) > long(8) && long(8) <= SNIPPET);
    }

    #[test]
    fn domain_filters_apply() {
        let one = ["example.com".to_string()];
        assert!(admits("https://docs.rs/foo", &[], &one) && !admits("https://sub.example.com/bar", &[], &one));
        assert!(admits("https://www.example.com/bar", &one, &[]) && !admits("https://notexample.com/bar", &one, &[]));
    }
}
