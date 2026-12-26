//! The research cache: one JSON file per fetched page, search or package
//! lookup, under Meccha's own place for the project (or `<session>/research/`
//! when the working directory is not a project). Schema:
//!
//! `pages/<stem>.json`
//! ```json
//! {"schema":1,"kind":"page","url":"<normalized url>","final_url":"…",
//!  "fetched_at":"<rfc3339>","validated_at":"<rfc3339>","ttl_secs":86400,
//!  "etag":"…"|null,"last_modified":"…"|null,"content_type":"text/html",
//!  "title":"…"|null,"text":"<extracted readable text (Markdown)>",
//!  "full_text":"<whole-page text, only from raw fetches>"|null,
//!  "session":"<root session id>"}
//! ```
//! `searches/<stem>.json`
//! ```json
//! {"schema":2,"kind":"search","query":"…","key":"<normalized query>",
//!  "fetched_at":"…","ttl_secs":86400,"dep_versions":["tokio@1.43.0"],
//!  "backends":["exa","parallel"],"results":[{"title","url","snippet",
//!  "date"?,"backends":[…],"score"}],"registry":"<package block>"|null}
//! ```
//! `<stem>` is a readable slug of the key plus its 64-bit FNV-1a hash
//! (`super::key_file_stem`). Files are written atomically (temp + rename);
//! a missing, unreadable or newer-schema file is a cache miss, never an
//! error. Nothing is ever deleted here; staleness is decided on read.

use super::rank::Ranked;
use super::{key_file_stem, normalize_url};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const SCHEMA: u32 = 1;
/// Searches stored by an older ranking are not reused.
pub const SEARCH_SCHEMA: u32 = 2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageEntry {
    pub schema: u32,
    pub kind: String,
    pub url: String,
    pub final_url: String,
    pub fetched_at: String,
    pub validated_at: String,
    pub ttl_secs: u64,
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub last_modified: Option<String>,
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub title: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_text: Option<String>,
    #[serde(default)]
    pub session: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchEntry {
    pub schema: u32,
    pub kind: String,
    pub query: String,
    pub key: String,
    pub fetched_at: String,
    pub ttl_secs: u64,
    #[serde(default)]
    pub dep_versions: Vec<String>,
    #[serde(default)]
    pub backends: Vec<String>,
    pub results: Vec<Ranked>,
    #[serde(default)]
    pub registry: Option<String>,
}

/// Where the cache lives: Meccha's own place for the folder when it is a
/// project (has `.git`) or Meccha keeps notes on it, else the
/// session's own `research/` directory.
pub fn cache_root(cwd: &Path, session_dir: &Path) -> PathBuf {
    let own = crate::memory::own::dir(cwd);
    if own.is_dir() || cwd.join(".git").exists() {
        own.join("research")
    } else {
        session_dir.join("research")
    }
}

pub fn page_path(root: &Path, url: &str) -> PathBuf {
    root.join("pages").join(format!("{}.json", key_file_stem(&normalize_url(url))))
}

pub fn search_path(root: &Path, key: &str) -> PathBuf {
    root.join("searches").join(format!("{}.json", key_file_stem(key)))
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    std::fs::write(&tmp, serde_json::to_string_pretty(value).unwrap_or_default())?;
    std::fs::rename(&tmp, path)
}

pub fn load_page(root: &Path, url: &str) -> Option<PageEntry> {
    read_json::<PageEntry>(&page_path(root, url)).filter(|e| e.schema <= SCHEMA && e.kind == "page")
}

pub fn save_page(root: &Path, entry: &PageEntry) -> std::io::Result<()> {
    write_json(&page_path(root, &entry.url), entry)
}

pub fn load_search(root: &Path, key: &str) -> Option<SearchEntry> {
    read_json::<SearchEntry>(&search_path(root, key)).filter(|e| e.schema == SEARCH_SCHEMA && e.kind == "search" && e.key == key)
}

pub fn save_search(root: &Path, entry: &SearchEntry) -> std::io::Result<()> {
    write_json(&search_path(root, &entry.key), entry)
}

fn age_secs(rfc3339: &str, now: chrono::DateTime<chrono::Utc>) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(rfc3339).ok().map(|t| (now - t.with_timezone(&chrono::Utc)).num_seconds())
}

/// What to do about a page given what the cache holds.
#[derive(Debug, Clone, PartialEq)]
pub enum PageDecision {
    /// Within its TTL: serve from cache with no request.
    UseCached,
    /// Stale but has validators: send a conditional GET with these headers;
    /// on 304 serve the cache.
    Revalidate(Vec<(String, String)>),
    /// Nothing usable: plain GET.
    Fetch,
}

pub fn page_decision(entry: Option<&PageEntry>, now: chrono::DateTime<chrono::Utc>, force: bool) -> PageDecision {
    let Some(entry) = entry else {
        return PageDecision::Fetch;
    };
    let fresh = age_secs(&entry.validated_at, now).map(|age| age >= 0 && (age as u64) < entry.ttl_secs).unwrap_or(false);
    if fresh && !force {
        return PageDecision::UseCached;
    }
    let headers = conditional_headers(entry);
    if headers.is_empty() {
        PageDecision::Fetch
    } else {
        PageDecision::Revalidate(headers)
    }
}

pub fn conditional_headers(entry: &PageEntry) -> Vec<(String, String)> {
    let mut headers = Vec::new();
    if let Some(etag) = entry.etag.as_deref().filter(|v| !v.is_empty()) {
        headers.push(("If-None-Match".to_string(), etag.to_string()));
    }
    if let Some(lm) = entry.last_modified.as_deref().filter(|v| !v.is_empty()) {
        headers.push(("If-Modified-Since".to_string(), lm.to_string()));
    }
    headers
}

/// A 304 answer: the cached copy is current again.
pub fn revalidated(mut entry: PageEntry, now: chrono::DateTime<chrono::Utc>, etag: Option<String>, last_modified: Option<String>) -> PageEntry {
    entry.validated_at = now.to_rfc3339();
    if etag.is_some() {
        entry.etag = etag;
    }
    if last_modified.is_some() {
        entry.last_modified = last_modified;
    }
    entry
}

/// A cached search is usable while within its TTL and the dependency
/// versions it was made for still match the project's.
pub fn search_usable(entry: &SearchEntry, now: chrono::DateTime<chrono::Utc>, dep_versions: &[String]) -> bool {
    let fresh = age_secs(&entry.fetched_at, now).map(|age| age >= 0 && (age as u64) < entry.ttl_secs).unwrap_or(false);
    fresh && entry.dep_versions == dep_versions
}

/// Pages opened here before, whatever their age, that have most of the
/// query's words: known without asking anybody.
pub fn known_pages(root: &Path, terms: &[String]) -> Vec<PageEntry> {
    let files = std::fs::read_dir(root.join("pages")).into_iter().flatten().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "json"));
    let mut found: Vec<(f64, PageEntry)> = files
        .take(400)
        .filter_map(|p| read_json::<PageEntry>(&p))
        .map(|e| (super::rank::coverage(&format!("{}\n{}\n{}", e.title.as_deref().unwrap_or(""), e.url, e.text).to_lowercase(), terms), e))
        .filter(|(covered, _)| *covered > 0.6)
        .collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| b.1.fetched_at.cmp(&a.1.fetched_at)));
    found.into_iter().take(4).map(|(_, e)| e).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(validated_at: &str, etag: Option<&str>, lm: Option<&str>) -> PageEntry {
        PageEntry {
            schema: SCHEMA,
            kind: "page".into(),
            url: normalize_url("https://docs.rs/tokio/"),
            final_url: "https://docs.rs/tokio/latest/tokio/".into(),
            fetched_at: validated_at.into(),
            validated_at: validated_at.into(),
            ttl_secs: 3600,
            etag: etag.map(str::to_string),
            last_modified: lm.map(str::to_string),
            content_type: "text/html".into(),
            title: Some("tokio".into()),
            text: "Tokio is a runtime.".into(),
            full_text: None,
            session: "s1".into(),
        }
    }

    fn at(s: &str) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&chrono::Utc)
    }

    #[test]
    fn conditional_get_decisions() {
        let now = at("2026-12-23T12:00:00Z");
        assert_eq!(page_decision(None, now, false), PageDecision::Fetch);
        let fresh = page("2026-12-23T11:30:00Z", Some("\"abc\""), None);
        assert_eq!(page_decision(Some(&fresh), now, false), PageDecision::UseCached);
        assert_eq!(
            page_decision(Some(&fresh), now, true),
            PageDecision::Revalidate(vec![("If-None-Match".into(), "\"abc\"".into())])
        );
        let stale = page("2026-12-23T10:00:00Z", Some("W/\"e\""), Some("Tue, 22 Dec 2026 17:29:00 GMT"));
        assert_eq!(
            page_decision(Some(&stale), now, false),
            PageDecision::Revalidate(vec![
                ("If-None-Match".into(), "W/\"e\"".into()),
                ("If-Modified-Since".into(), "Tue, 22 Dec 2026 17:29:00 GMT".into()),
            ])
        );
        let no_validators = page("2026-12-23T10:00:00Z", None, None);
        assert_eq!(page_decision(Some(&no_validators), now, false), PageDecision::Fetch);
        let renewed = revalidated(stale, now, Some("\"new\"".into()), None);
        assert_eq!(renewed.validated_at, now.to_rfc3339());
        assert_eq!(renewed.fetched_at, "2026-12-23T10:00:00Z", "fetch date stays the original");
        assert_eq!(renewed.etag.as_deref(), Some("\"new\""));
        assert_eq!(page_decision(Some(&renewed), now, false), PageDecision::UseCached);
    }

    #[test]
    fn pages_and_searches_round_trip_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("research");
        let entry = page("2026-12-23T11:30:00Z", None, None);
        save_page(&root, &entry).unwrap();
        // Any spelling of the same URL finds it.
        assert_eq!(load_page(&root, "https://DOCS.rs/tokio#x").unwrap(), entry);
        assert!(load_page(&root, "https://docs.rs/serde").is_none());
        let name = page_path(&root, &entry.url).file_name().unwrap().to_string_lossy().to_string();
        assert!(name.starts_with("https-docs-rs-tokio-") && name.ends_with(".json"), "{name}");

        let search = SearchEntry {
            schema: SEARCH_SCHEMA,
            kind: "search".into(),
            query: "Tokio select".into(),
            key: "select tokio".into(),
            fetched_at: "2026-12-23T11:00:00Z".into(),
            ttl_secs: 7200,
            dep_versions: vec!["tokio@1.43.0".into()],
            backends: vec!["bing".into()],
            results: vec![],
            registry: None,
        };
        save_search(&root, &search).unwrap();
        let loaded = load_search(&root, "select tokio").unwrap();
        let now = at("2026-12-23T12:00:00Z");
        assert!(search_usable(&loaded, now, &["tokio@1.43.0".to_string()]));
        assert!(!search_usable(&loaded, now, &["tokio@1.44.0".to_string()]), "dependency changed");
        assert!(!search_usable(&loaded, at("2026-12-23T14:00:00Z"), &["tokio@1.43.0".to_string()]), "expired");
        std::fs::write(search_path(&root, "select tokio"), "{broken").unwrap();
        assert!(load_search(&root, "select tokio").is_none(), "damaged file is a miss");
    }

    #[test]
    fn root_is_project_or_session() {
        let dir = tempfile::tempdir().unwrap();
        let session = dir.path().join("session");
        assert_eq!(cache_root(dir.path(), &session), session.join("research"));
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        assert_eq!(cache_root(dir.path(), &session), crate::memory::own::dir(dir.path()).join("research"));
    }
}
