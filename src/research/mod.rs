//! Research support behind the WebSearch and WebFetch tools.
//!
//! Everything here is deterministic and provider-agnostic: search backends
//! with block detection and cooldowns (`backends`), which of them to ask and
//! when to stop (`chain`), merged ranking with a relevance check (`rank`),
//! readability-style extraction (`html`), outline plus BM25 chunk selection
//! (`chunks`), PDF text (`pdf`), package registries and `llms.txt`
//! (`registry`), the on-disk research cache (`cache`) and the citation check
//! (`citations`). Network calls live in `crate::tools::web`; this module only
//! parses, decides and stores, so it is unit-tested without a network.

pub mod backends;
pub mod cache;
pub mod chain;
pub mod chunks;
pub mod citations;
pub mod exchange;
pub mod html;
#[cfg(test)]
mod live_bench;
pub mod pdf;
pub mod pictures;
pub mod rank;
pub mod registry;
pub mod shell_fetch;
pub mod sites;

use serde_json::Value;

/// Optional `research` block of the user's config file. Every key is
/// optional; nothing here is required for keyless search to work.
///
/// ```json
/// "research": {
///   "searxng_url": "https://searx.example.org",
///   "brave_api_key_env": "BRAVE_API_KEY",
///   "tavily_api_key_env": "TAVILY_API_KEY",
///   "exa_api_key_env": "EXA_API_KEY",
///   "backends": ["exa", "parallel", "mwmbl", "duckduckgo"],
///   "search_ttl_hours": 24,
///   "page_ttl_hours": 24,
///   "min_interval_ms": 1500,
///   "boost_domains": ["internal-docs.example.com"],
///   "penalize_domains": ["spammy.example"]
/// }
/// ```
///
/// Keys may also be given literally (`brave_api_key`), but an `_env` name is
/// preferred so the config file holds no secret.
#[derive(Clone, Debug, PartialEq)]
pub struct ResearchConfig {
    pub searxng_url: Option<String>,
    pub brave_key: Option<String>,
    pub tavily_key: Option<String>,
    pub exa_key: Option<String>,
    /// The only keyless backends to use, in order (names from
    /// `BackendKind::name`); all of `backends::KEYLESS` when absent.
    pub backends: Option<Vec<String>>,
    pub search_ttl_secs: u64,
    pub page_ttl_secs: u64,
    pub min_interval_ms: u64,
    pub boost_domains: Vec<String>,
    pub penalize_domains: Vec<String>,
}

pub const DEFAULT_SEARCH_TTL_SECS: u64 = 24 * 3600;
pub const DEFAULT_PAGE_TTL_SECS: u64 = 24 * 3600;
/// Searches that ask for the latest or current state go stale fast.
pub const VOLATILE_SEARCH_TTL_SECS: u64 = 3600;
pub const DEFAULT_MIN_INTERVAL_MS: u64 = 1500;

impl Default for ResearchConfig {
    fn default() -> Self {
        ResearchConfig {
            searxng_url: None,
            brave_key: None,
            tavily_key: None,
            exa_key: None,
            backends: None,
            search_ttl_secs: DEFAULT_SEARCH_TTL_SECS,
            page_ttl_secs: DEFAULT_PAGE_TTL_SECS,
            min_interval_ms: DEFAULT_MIN_INTERVAL_MS,
            boost_domains: Vec::new(),
            penalize_domains: Vec::new(),
        }
    }
}

impl ResearchConfig {
    /// Read the `research` block of the config file (never writes it).
    pub fn load() -> ResearchConfig {
        let value = crate::config::load_app_config().ok().and_then(|c| c.research);
        match value {
            Some(v) => ResearchConfig::from_value(&v, |name| std::env::var(name).ok()),
            None => ResearchConfig::default(),
        }
    }

    /// Parse a `research` block; `env` resolves `*_env` key names.
    pub fn from_value(value: &Value, env: impl Fn(&str) -> Option<String>) -> ResearchConfig {
        let mut cfg = ResearchConfig::default();
        let text = |key: &str| {
            value
                .get(key)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let key = |name: &str| {
            text(&format!("{name}_api_key")).or_else(|| {
                text(&format!("{name}_api_key_env"))
                    .and_then(|var| env(&var))
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty())
            })
        };
        cfg.searxng_url = text("searxng_url").map(|u| u.trim_end_matches('/').to_string());
        cfg.brave_key = key("brave");
        cfg.tavily_key = key("tavily");
        cfg.exa_key = key("exa");
        let list = |key: &str| -> Option<Vec<String>> {
            value.get(key).and_then(|v| v.as_array()).map(|items| {
                items
                    .iter()
                    .filter_map(|i| i.as_str())
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
        };
        cfg.backends = list("backends");
        cfg.boost_domains = list("boost_domains").unwrap_or_default();
        cfg.penalize_domains = list("penalize_domains").unwrap_or_default();
        let hours = |key: &str| value.get(key).and_then(|v| v.as_f64()).filter(|h| *h >= 0.0);
        if let Some(h) = hours("search_ttl_hours") {
            cfg.search_ttl_secs = (h * 3600.0) as u64;
        }
        if let Some(h) = hours("page_ttl_hours") {
            cfg.page_ttl_secs = (h * 3600.0) as u64;
        }
        if let Some(ms) = value.get("min_interval_ms").and_then(|v| v.as_u64()) {
            cfg.min_interval_ms = ms;
        }
        cfg
    }
}

/// True for agent types meant for research (`researcher`, or any custom
/// agent whose name says research). Such agents never sit queued.
pub fn is_research_agent(name: &str) -> bool {
    name.to_ascii_lowercase().contains("research")
}

/// The root session id of a (sub)agent session: subagent ids are
/// `<parent>-sub-<n>-<hex>`, and a whole agent tree is one research session.
pub fn session_root(session_id: &str) -> &str {
    session_id.split("-sub-").next().unwrap_or(session_id)
}

/// Lowercased host of a URL, without port.
pub fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit_once('@').map(|(_, h)| h).unwrap_or(host);
    host.split(':').next().unwrap_or("").to_ascii_lowercase()
}

/// A URL in a canonical form for keys and comparisons: lowercase scheme and
/// host, no fragment, no default port, no tracking parameters, no trailing
/// slash on non-root paths.
pub fn normalize_url(raw: &str) -> String {
    let Ok(mut url) = reqwest::Url::parse(raw.trim()) else {
        return raw.trim().to_string();
    };
    url.set_fragment(None);
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| {
            let k = k.to_ascii_lowercase();
            !(k.starts_with("utm_") || matches!(k.as_str(), "fbclid" | "gclid" | "msclkid" | "ref_src" | "srsltid" | "mc_cid" | "mc_eid"))
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    if kept.is_empty() {
        url.set_query(None);
    } else {
        let mut pairs = url.query_pairs_mut();
        pairs.clear();
        for (k, v) in &kept {
            pairs.append_pair(k, v);
        }
    }
    let mut out = url.to_string();
    if url.path().len() > 1 && url.path().ends_with('/') && url.query().is_none() {
        out.pop();
    }
    out
}

/// Identity of a URL for merging search results: also ignores scheme, a
/// leading `www.` and needless percent-encoding (`%5F` for `_`).
pub fn url_identity(raw: &str) -> String {
    static ENCODED: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let encoded = ENCODED.get_or_init(|| regex::Regex::new("%[0-9A-Fa-f]{2}").unwrap());
    let normalized = normalize_url(raw);
    let normalized = encoded.replace_all(&normalized, |c: &regex::Captures| {
        let byte = u8::from_str_radix(&c[0][1..], 16).unwrap_or(0) as char;
        if byte.is_ascii_alphanumeric() || matches!(byte, '-' | '_' | '.' | '~') { byte.to_string() } else { c[0].to_ascii_uppercase() }
    });
    let rest = normalized.split_once("://").map(|(_, r)| r).unwrap_or(normalized.as_ref());
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    let rest = rest.strip_suffix("/index.html").unwrap_or(rest);
    rest.trim_end_matches('/').to_string()
}

const STOPWORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "can", "do", "does", "for", "from", "how", "i", "in", "is",
    "it", "of", "on", "or", "the", "to", "what", "when", "where", "which", "who", "why", "with", "vs", "versus",
];

/// Search terms of a query: lowercase words (keeping `site:`, `c++`, `c#`
/// and dotted names together), stopwords dropped.
pub fn query_terms(query: &str) -> Vec<String> {
    let lower = query.to_lowercase();
    lower
        .split(|c: char| !(c.is_alphanumeric() || matches!(c, ':' | '.' | '-' | '_' | '+' | '#' | '/' | '@')))
        .map(|t| t.trim_matches(|c: char| matches!(c, '.' | '-' | ':' | '/')))
        .filter(|t| !t.is_empty() && !STOPWORDS.contains(t))
        .map(str::to_string)
        .collect()
}

/// Order-insensitive key of a query: its unique terms, sorted.
pub fn normalize_query(query: &str) -> String {
    let mut terms = query_terms(query);
    terms.sort();
    terms.dedup();
    terms.join(" ")
}

/// Jaccard similarity of two queries' term sets (1.0 = same terms).
pub fn query_similarity(a: &str, b: &str) -> f64 {
    let a: std::collections::BTreeSet<String> = query_terms(a).into_iter().collect();
    let b: std::collections::BTreeSet<String> = query_terms(b).into_iter().collect();
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let inter = a.intersection(&b).count() as f64;
    let union = a.union(&b).count() as f64;
    if union == 0.0 {
        0.0
    } else {
        inter / union
    }
}

/// Terms of a query that results must contain to be on topic: quoted
/// phrases, words with digits (versions, years, ids, error codes) and
/// `site:` hosts.
pub fn distinctive_terms(query: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = String::new();
    for (i, part) in query.split('"').enumerate() {
        if i % 2 == 1 && !part.trim().is_empty() {
            out.push(format!("\"{}\"", part.trim().to_lowercase()));
        } else {
            rest.push_str(part);
            rest.push(' ');
        }
    }
    for term in query_terms(&rest) {
        let keep = term.starts_with("site:") || (term.chars().any(|c| c.is_ascii_digit()) && term.chars().count() >= 2);
        if keep && !out.contains(&term) {
            out.push(term);
        }
    }
    out
}

/// A search as the backends need it: the words, and the sites to keep to or
/// leave out (from the tool's domain lists and `site:` words in the query).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SearchQuery {
    pub text: String,
    pub allowed: Vec<String>,
    pub blocked: Vec<String>,
}

/// `https://www.docs.rs/tokio` or `*.docs.rs` → `docs.rs`.
fn site_host(raw: &str) -> String {
    host_of(raw.trim().trim_start_matches("*.").trim_start_matches('.')).trim_start_matches("www.").to_string()
}

impl SearchQuery {
    pub fn parse(query: &str, allowed: &[String], blocked: &[String]) -> SearchQuery {
        let hosts = |list: &[String]| {
            let mut out: Vec<String> = list.iter().map(|d| site_host(d)).filter(|d| !d.is_empty()).collect();
            out.dedup();
            out
        };
        let mut search = SearchQuery { text: String::new(), allowed: hosts(allowed), blocked: hosts(blocked) };
        let site = |word: &str| {
            let word = word.trim_matches(|c| c == '(' || c == ')');
            let (out, rest) = word.strip_prefix('-').map(|r| (true, r)).unwrap_or((false, word));
            let rest = rest.strip_prefix("site:")?;
            let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
            (!site_host(host).is_empty()).then(|| (out, site_host(host), path.to_string()))
        };
        let words: Vec<&str> = query.split_whitespace().collect();
        let mut text: Vec<String> = Vec::new();
        for (i, word) in words.iter().enumerate() {
            if let Some((out, host, path)) = site(word) {
                let list = if out { &mut search.blocked } else { &mut search.allowed };
                if !list.contains(&host) {
                    list.push(host);
                }
                if !out && !path.is_empty() {
                    text.push(path.replace('/', " ").trim().to_string());
                }
                continue;
            }
            let beside_site = i.checked_sub(1).map(|p| site(words[p]).is_some()).unwrap_or(false) || words.get(i + 1).map(|w| site(w).is_some()).unwrap_or(false);
            if *word == "OR" && beside_site {
                continue;
            }
            text.push(word.to_string());
        }
        search.text = text.join(" ");
        if search.text.is_empty() {
            // Only sites: search their names.
            search.text = search.allowed.join(" ");
        }
        search
    }

    /// Whether a result URL is on the asked sites.
    pub fn admits(&self, url: &str) -> bool {
        rank::admits(url, &self.allowed, &self.blocked)
    }

    /// The words, then `site:a site:b -site:c`.
    pub fn with_sites(&self) -> String {
        let mut out = self.text.clone();
        for d in &self.allowed {
            out.push_str(&format!(" site:{d}"));
        }
        for d in &self.blocked {
            out.push_str(&format!(" -site:{d}"));
        }
        out
    }

    /// For engines with search operators: `(site:a OR site:b)`, and a
    /// negative number without its sign, which they would read as "leave
    /// this out" (`-16 LUFS`).
    pub fn keyword_form(&self) -> String {
        let words: Vec<&str> = self
            .text
            .split_whitespace()
            .map(|w| w.strip_prefix('-').filter(|r| r.starts_with(|c: char| c.is_ascii_digit() || c == '.')).unwrap_or(w))
            .collect();
        let mut out = words.join(" ");
        if !self.allowed.is_empty() {
            let sites: Vec<String> = self.allowed.iter().map(|d| format!("site:{d}")).collect();
            out.push_str(&if sites.len() == 1 { format!(" {}", sites[0]) } else { format!(" ({})", sites.join(" OR ")) });
        }
        for d in &self.blocked {
            out.push_str(&format!(" -site:{d}"));
        }
        out
    }
}

/// Whether a query asks for the newest state of something.
pub fn is_volatile_query(query: &str) -> bool {
    let lower = query.to_ascii_lowercase();
    ["latest", "current", "newest", "today", "this week", "this month", "news", "recent", "just released"]
        .iter()
        .any(|w| lower.contains(w))
}

/// 64-bit FNV-1a: a stable (cross-version, cross-platform) hash for keys.
pub fn stable_hash(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in text.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// A short readable file-name stem for a key, plus its hash.
pub fn key_file_stem(key: &str) -> String {
    let mut slug = String::new();
    for c in key.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
        if slug.len() >= 48 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    format!("{}{}{:016x}", slug, if slug.is_empty() { "" } else { "-" }, stable_hash(key))
}

/// Shorten text to `max` chars on one line, with an ellipsis.
pub fn shorten(text: &str, max: usize) -> String {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() > max {
        format!("{}…", clean.chars().take(max.saturating_sub(1)).collect::<String>())
    } else {
        clean
    }
}

/// `1234567` → `1,234,567`.
pub fn group_digits(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "3h ago" style age of an RFC 3339 timestamp.
pub fn age_label(rfc3339: &str, now: chrono::DateTime<chrono::Utc>) -> String {
    let Ok(then) = chrono::DateTime::parse_from_rfc3339(rfc3339) else {
        return "earlier".to_string();
    };
    let secs = (now - then.with_timezone(&chrono::Utc)).num_seconds().max(0);
    if secs < 90 {
        "just now".to_string()
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 48 * 3600 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn searches_split_into_words_and_sites() {
        assert_eq!(distinctive_terms("Rust 1.100 \"let chains\" release"), vec!["\"let chains\"", "1.100"]);
        assert!(distinctive_terms("latest stable rust release").is_empty());
        let own = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let s = SearchQuery::parse("partial index (site:postgresql.org OR site:www.sqlite.org/docs) -site:x.example", &[], &[]);
        assert_eq!((s.text.as_str(), &s.allowed, &s.blocked), ("partial index docs", &own(&["postgresql.org", "sqlite.org"]), &own(&["x.example"])));
        assert_eq!(s.with_sites(), "partial index docs site:postgresql.org site:sqlite.org -site:x.example");
        assert_eq!(s.keyword_form(), "partial index docs (site:postgresql.org OR site:sqlite.org) -site:x.example");
        assert!(s.admits("https://www.sqlite.org/partialindex.html") && !s.admits("https://notsqlite.org/"));
        let s = SearchQuery::parse("this OR that", &own(&["https://docs.rs/tokio", "*.example.org"]), &[]);
        assert_eq!((s.text.as_str(), s.allowed), ("this OR that", own(&["docs.rs", "example.org"])));
        // A sign is not an operator; a real exclusion is.
        let s = SearchQuery::parse("solder paste -40 C -lead", &[], &[]);
        assert_eq!(s.text, "solder paste -40 C -lead");
        assert_eq!(s.keyword_form(), "solder paste 40 C -lead");
        assert_eq!(SearchQuery::parse("site:docs.rs", &[], &[]).text, "docs.rs");
    }

    #[test]
    fn config_reads_keys_from_env_names_and_literals() {
        let value = json!({
            "searxng_url": "https://searx.example/",
            "brave_api_key_env": "MY_BRAVE",
            "exa_api_key": "literal",
            "backends": ["Marginalia", "bing"],
            "search_ttl_hours": 2,
            "min_interval_ms": 10
        });
        let cfg = ResearchConfig::from_value(&value, |name| (name == "MY_BRAVE").then(|| "k1".to_string()));
        assert_eq!(cfg.searxng_url.as_deref(), Some("https://searx.example"));
        assert_eq!(cfg.brave_key.as_deref(), Some("k1"));
        assert_eq!(cfg.exa_key.as_deref(), Some("literal"));
        assert_eq!(cfg.tavily_key, None);
        assert_eq!(cfg.backends, Some(vec!["marginalia".to_string(), "bing".to_string()]));
        assert_eq!(cfg.search_ttl_secs, 7200);
        assert_eq!(cfg.page_ttl_secs, DEFAULT_PAGE_TTL_SECS);
        assert_eq!(cfg.min_interval_ms, 10);
        assert_eq!(ResearchConfig::from_value(&json!({}), |_| None), ResearchConfig::default());
    }

    #[test]
    fn urls_normalize_for_keys_and_identity() {
        assert_eq!(
            normalize_url("HTTPS://Docs.RS/tokio/latest/?utm_source=x&a=1#section"),
            "https://docs.rs/tokio/latest/?a=1"
        );
        assert_eq!(normalize_url("https://example.com/a/b/"), "https://example.com/a/b");
        assert_eq!(normalize_url("https://example.com/"), "https://example.com/");
        assert_eq!(url_identity("http://www.example.com/a/"), url_identity("https://example.com/a"));
        assert_eq!(url_identity("https://a.example/error%5fcodes?srsltid=x"), url_identity("http://a.example/error_codes"));
        assert_ne!(url_identity("https://a.example/a%2Fb"), url_identity("https://a.example/a/b"));
        assert_eq!(host_of("https://user@Docs.rs:443/x"), "docs.rs");
    }

    #[test]
    fn queries_normalize_and_compare() {
        assert_eq!(normalize_query("How to use the Tokio select! macro"), normalize_query("tokio select macro use"));
        assert!(query_similarity("tokio select macro example", "tokio select! macro examples") > 0.5);
        assert!(query_similarity("tokio select", "python asyncio gather") < 0.1);
        assert!(query_terms("site:docs.rs c++ serde").contains(&"site:docs.rs".to_string()));
        assert!(is_volatile_query("latest tokio version"));
        assert!(!is_volatile_query("tokio select macro"));
    }

    #[test]
    fn keys_are_stable_and_readable() {
        assert_eq!(stable_hash("abc"), 0xe71fa2190541574b);
        let stem = key_file_stem("https://docs.rs/tokio");
        assert!(stem.starts_with("https-docs-rs-tokio-"), "{stem}");
        assert_eq!(session_root("s1-sub-3-abc123-sub-4-def"), "s1");
        assert!(is_research_agent("researcher") && is_research_agent("deep-Research") && !is_research_agent("Explore"));
        assert_eq!(group_digits(1234567), "1,234,567");
    }
}
