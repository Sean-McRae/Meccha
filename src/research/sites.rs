//! Searching one site through what it publishes about itself: the index its
//! own search box uses (Sphinx, MkDocs), `llms.txt`, its sitemap, and the
//! links of its front pages. For the times no search engine answers.
//!
//! The network is passed in, so this is tested without one.

use super::html::{strip_html, unescape};
use super::rank::{self, SearchHit};
use futures_util::future::{join_all, BoxFuture};
use regex::Regex;
use reqwest::Url;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// A file of the site: the address it was found at, and its text.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub url: String,
    pub body: String,
}

/// Opens an address; `None` when there is nothing or it may not be opened.
pub type Open<'a> = &'a (dyn Fn(String) -> BoxFuture<'a, Option<Page>> + Sync);

const SHOWN: usize = 8;
/// Parts of a divided sitemap that are read.
const PARTS: usize = 6;

/// What a site's robots.txt says to every program.
#[derive(Default)]
pub struct Rules {
    rules: Vec<(bool, String)>,
    maps: Vec<String>,
}

impl Rules {
    pub fn read(text: &str) -> Rules {
        let mut out = Rules::default();
        let (mut own, mut any): (Vec<_>, Vec<_>) = Default::default();
        let (mut agents, mut naming): (Vec<String>, bool) = (Vec::new(), false);
        for line in text.lines() {
            let Some((key, value)) = line.split('#').next().unwrap_or("").split_once(':') else { continue };
            let value = value.trim();
            match key.trim().to_ascii_lowercase().as_str() {
                "sitemap" => out.maps.push(value.to_string()),
                "user-agent" => {
                    if !std::mem::replace(&mut naming, true) {
                        agents.clear();
                    }
                    agents.push(value.to_ascii_lowercase());
                }
                key @ ("allow" | "disallow") => {
                    naming = false;
                    let rule = (key == "allow", value.to_string());
                    if value.is_empty() {
                    } else if agents.iter().any(|a| a.contains("meccha")) {
                        own.push(rule);
                    } else if agents.iter().any(|a| a == "*") {
                        any.push(rule);
                    }
                }
                _ => {}
            }
        }
        out.rules = if own.is_empty() { any } else { own };
        out
    }

    /// The longest rule that fits decides; a tie is a yes.
    pub fn allow(&self, url: &str) -> bool {
        let Ok(url) = Url::parse(url) else { return false };
        let path = url.query().map(|q| format!("{}?{q}", url.path())).unwrap_or_else(|| url.path().to_string());
        let fits = |rule: &str| {
            let (rule, whole) = rule.strip_suffix('$').map_or((rule, false), |r| (r, true));
            let mut rest = path.as_str();
            for (i, part) in rule.split('*').enumerate() {
                match if i == 0 { rest.starts_with(part).then_some(0) } else { rest.find(part) } {
                    Some(at) => rest = &rest[at + part.len()..],
                    None => return false,
                }
            }
            !whole || rest.is_empty() || rule.ends_with('*')
        };
        self.rules.iter().filter(|r| fits(&r.1)).max_by_key(|r| (r.1.len(), r.0)).is_none_or(|r| r.0)
    }
}

/// Pages of `host` for a query, best first. Empty when the site publishes
/// nothing that fits, or could not be opened.
pub async fn search(host: &str, query: &str, open: Open<'_>) -> Vec<SearchHit> {
    let terms = rank::content_terms(query);
    let root = format!("https://{host}/");
    let (robots, home) = tokio::join!(open(format!("{root}robots.txt")), open(root.clone()));
    let rules = robots.filter(|r| !is_html(&r.body)).map(|r| Rules::read(&r.body)).unwrap_or_default();
    let base = home.as_ref().map(|h| h.url.clone()).unwrap_or(root);
    let get = |path: String| {
        let url = Url::parse(&base).ok().and_then(|b| b.join(&path).ok()).map(|u| u.to_string()).filter(|u| rules.allow(u));
        async move {
            match url {
                Some(url) => open(url).await,
                None => None,
            }
        }
    };
    let (sphinx, mkdocs, list) = tokio::join!(get("searchindex.js".into()), get("search/search_index.json".into()), get("/llms.txt".into()));
    let front = home.as_ref().map(|h| h.body.as_str()).unwrap_or("");
    let mut found = sphinx.map(|p| sphinx_hits(&p, front, &terms)).unwrap_or_default();
    found.extend(mkdocs.map(|p| mkdocs_hits(&p, &terms)).unwrap_or_default());
    if found.is_empty() {
        let mut pages: Vec<(String, String)> = list.filter(|p| !is_html(&p.body)).map(|p| listed(&p)).unwrap_or_default();
        let maps = if rules.maps.is_empty() { vec!["/sitemap.xml".to_string()] } else { rules.maps.clone() };
        let maps: Vec<Page> = join_all(maps.into_iter().take(3).map(&get)).await.into_iter().flatten().collect();
        for map in maps {
            let places = locations(&map.body);
            if !map.body.contains("<sitemapindex") {
                pages.extend(places.into_iter().map(|u| (words(&u), u)));
                continue;
            }
            let mut parts: Vec<(usize, String)> = places.into_iter().enumerate().collect();
            parts.sort_by(|a, b| rank::coverage(&words(&b.1), &terms).total_cmp(&rank::coverage(&words(&a.1), &terms)).then(a.0.cmp(&b.0)));
            let parts = join_all(parts.into_iter().take(PARTS).map(|(_, u)| get(u))).await;
            pages.extend(parts.into_iter().flatten().flat_map(|p| locations(&p.body)).map(|u| (words(&u), u)));
        }
        if let Some(home) = &home {
            let links = links(home);
            // The pages that lead to the rest, one step further.
            let ways: Vec<String> = links.iter().filter(|(t, u)| ["doc", "index", "map", "content", "guide", "manual", "reference"].iter().any(|w| t.to_lowercase().contains(w) || words(u).contains(w))).map(|(_, u)| u.clone()).take(4).collect();
            pages.extend(links);
            pages.extend(join_all(ways.into_iter().map(&get)).await.into_iter().flatten().flat_map(|p| self::links(&p)));
        }
        found = by_words(pages, &terms);
    }
    let mut seen = HashSet::new();
    let within = |url: &str| Url::parse(url).ok().and_then(|u| u.host_str().map(|h| h == host || h.ends_with(&format!(".{host}")))).unwrap_or(false);
    found.retain(|h| within(&h.url) && rules.allow(&h.url) && seen.insert(super::url_identity(&h.url)));
    found.truncate(SHOWN);
    for (i, h) in found.iter_mut().enumerate() {
        h.position = i + 1;
        h.backend = host.to_string();
    }
    found
}

fn hit(title: &str, url: String, snippet: &str) -> SearchHit {
    SearchHit { title: super::shorten(title.trim(), 200), url, snippet: super::shorten(snippet.trim(), 4_000), date: None, backend: String::new(), position: 0 }
}

fn is_html(body: &str) -> bool {
    let head = body.trim_start().get(..15).unwrap_or("").to_ascii_lowercase();
    head.starts_with("<!doctype html") || head.starts_with("<html")
}

/// The words in an address after its host.
fn words(url: &str) -> String {
    let path = url.split_once("://").and_then(|(_, r)| r.split_once('/')).map(|(_, p)| p).unwrap_or("");
    super::backends::percent_decode(path).replace(['/', '-', '_', '.'], " ").to_lowercase()
}

fn locations(xml: &str) -> Vec<String> {
    let Ok(loc) = Regex::new(r"(?is)<loc>\s*(?:<!\[CDATA\[)?\s*(https?://[^<\]\s]+)") else { return Vec::new() };
    loc.captures_iter(xml).map(|c| unescape(&c[1])).collect()
}

/// `- [Title](address): what it is` lines.
fn listed(page: &Page) -> Vec<(String, String)> {
    let (Ok(link), Ok(base)) = (Regex::new(r"(?m)\[([^\]]+)\]\(([^)\s]+)\)(.*)$"), Url::parse(&page.url)) else { return Vec::new() };
    link.captures_iter(&page.body).filter_map(|c| Some((format!("{}{}", &c[1], &c[3]), base.join(&c[2]).ok()?.to_string()))).collect()
}

fn links(page: &Page) -> Vec<(String, String)> {
    let (Ok(link), Ok(base)) = (Regex::new(r#"(?is)<a\b[^>]*?\bhref\s*=\s*["']?([^"'\s>]+)[^>]*>(.*?)</a>"#), Url::parse(&page.url)) else { return Vec::new() };
    link.captures_iter(&page.body)
        .filter_map(|c| {
            let mut url = base.join(&unescape(&c[1])).ok().filter(|u| u.scheme().starts_with("http"))?;
            url.set_fragment(None);
            let text = strip_html(&c[2]).split_whitespace().collect::<Vec<_>>().join(" ");
            (!text.is_empty()).then(|| (text, url.to_string()))
        })
        .collect()
}

/// Pages whose name or address has the most of the query's words.
fn by_words(pages: Vec<(String, String)>, terms: &[String]) -> Vec<SearchHit> {
    let mut scored: Vec<(f64, usize, SearchHit)> = pages
        .into_iter()
        .map(|(title, url)| (rank::coverage(&format!("{} {}", title.to_lowercase(), words(&url)), terms), url.len(), hit(&title, url, "")))
        .filter(|(score, ..)| *score > 0.0)
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, h)| h).take(SHOWN * 4).collect()
}

/// MkDocs: every section with its text.
fn mkdocs_hits(page: &Page, terms: &[String]) -> Vec<SearchHit> {
    let data = serde_json::from_str::<Value>(&page.body).unwrap_or(Value::Null);
    let Some(base) = Url::parse(&page.url).ok().and_then(|u| u.join("..").ok()) else { return Vec::new() };
    let mut scored: Vec<(f64, SearchHit)> = data["docs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| {
            let (title, text) = (strip_html(d["title"].as_str()?), strip_html(d["text"].as_str().unwrap_or("")));
            let score = 2.0 * rank::coverage(&title.to_lowercase(), terms) + rank::coverage(&text.to_lowercase(), terms);
            Some((score, hit(&title, base.join(d["location"].as_str()?).ok()?.to_string(), &rank::best_passage(&text, terms, 600))))
        })
        .filter(|(score, _)| *score > 0.0)
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.into_iter().map(|(_, h)| h).take(SHOWN * 2).collect()
}

/// Names of an object without their quotes, as older Sphinx writes them,
/// get them.
fn quoted_names(js: &str) -> String {
    let mut out = String::with_capacity(js.len() + js.len() / 8);
    let mut chars = js.chars().peekable();
    let (mut inside, mut last) = (false, ' ');
    while let Some(c) = chars.next() {
        if inside {
            out.push(c);
            match c {
                '\\' => out.extend(chars.next()),
                '"' => inside = false,
                _ => {}
            }
            last = c;
            continue;
        }
        if matches!(last, '{' | ',') && (c.is_alphanumeric() || c == '_' || c == '$') {
            let mut name = String::from(c);
            while let Some(n) = chars.next_if(|n| n.is_alphanumeric() || matches!(n, '_' | '$')) {
                name.push(n);
            }
            out.push_str(&if chars.peek() == Some(&':') { format!("\"{name}\"") } else { name });
            last = 'x';
            continue;
        }
        inside = c == '"';
        out.push(c);
        if !c.is_whitespace() {
            last = c;
        }
    }
    out
}

/// Sphinx: which documents have which (stemmed) words, and all headings.
fn sphinx_hits(page: &Page, front: &str, terms: &[String]) -> Vec<SearchHit> {
    let Some(json) = page.body.split_once("setIndex(").and_then(|(_, r)| r.rsplit_once(')')).map(|(j, _)| j) else { return Vec::new() };
    let Ok(index) = serde_json::from_str::<Value>(json).or_else(|_| serde_json::from_str(&quoted_names(json))) else { return Vec::new() };
    let names: Vec<&str> = index["docnames"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let titles: Vec<&str> = index["titles"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let Ok(base) = Url::parse(&page.url) else { return Vec::new() };
    if names.is_empty() {
        return Vec::new();
    }
    // Sites that serve folders instead of files link no `.html`.
    let files = front.is_empty() || front.contains(".html\"") || front.contains(".html#");
    let address = |doc: usize| base.join(&if files { format!("{}.html", names[doc]) } else { format!("{}/", names[doc].trim_end_matches("index").trim_end_matches('/')) }).ok();
    let docs = |v: &Value| -> Vec<usize> {
        let one = |n: &Value| n.as_u64().map(|n| n as usize).filter(|n| *n < names.len());
        v.as_array().map(|a| a.iter().filter_map(one).collect()).unwrap_or_else(|| one(v).into_iter().collect())
    };
    // The index holds stems: the longest beginning of a word that it has.
    let having = |table: &Value, term: &str| {
        let chars: Vec<char> = term.chars().collect();
        (chars.len().saturating_sub(5).max(3).min(chars.len())..=chars.len()).rev().map(|n| docs(&table[chars[..n].iter().collect::<String>()])).find(|d| !d.is_empty()).unwrap_or_default()
    };
    let mut score: HashMap<usize, (f64, HashSet<&str>)> = HashMap::new();
    let parts: Vec<&str> = terms.iter().flat_map(|t| t.split(|c: char| !c.is_alphanumeric() && c != '_')).filter(|t| !t.is_empty()).collect();
    for term in &parts {
        for (table, weight) in [(&index["titleterms"], 2.0), (&index["terms"], 1.0)] {
            let with = having(table, term);
            let rare = (names.len() as f64 / with.len().max(1) as f64).ln() + 0.2;
            for doc in with {
                let of = score.entry(doc).or_default();
                of.0 += weight * rare;
                of.1.insert(term);
            }
        }
    }
    // A heading that has the words leads to its very place.
    let mut heads: HashMap<usize, (f64, String, String)> = HashMap::new();
    for (title, places) in index["alltitles"].as_object().into_iter().flatten() {
        let covered = rank::coverage(&title.to_lowercase(), terms);
        for place in places.as_array().into_iter().flatten().filter(|_| covered > 0.0) {
            let Some(doc) = place[0].as_u64().map(|d| d as usize).filter(|d| *d < names.len()) else { continue };
            if heads.get(&doc).is_none_or(|h| h.0 < covered) {
                heads.insert(doc, (covered, title.clone(), place[1].as_str().unwrap_or("").to_string()));
            }
        }
    }
    let most = score.values().map(|s| s.0).fold(1.0, f64::max);
    for (doc, (covered, head, _)) in &heads {
        let of = score.entry(*doc).or_default();
        of.0 += most * covered;
        let head = head.to_lowercase();
        of.1.extend(parts.iter().filter(|p| rank::coverage(&head, &[p.to_string()]) > 0.0));
    }
    // A page with all of the words before one that is only about one of them.
    let mut order: Vec<(usize, f64)> = score.into_iter().map(|(doc, (sum, has))| (doc, sum * has.len() as f64)).collect();
    order.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    order
        .into_iter()
        .take(SHOWN * 2)
        .filter_map(|(doc, _)| {
            let mut url = address(doc)?;
            let title = strip_html(titles.get(doc).copied().unwrap_or(names[doc]));
            let section = heads.get(&doc).filter(|h| strip_html(&h.1) != title);
            url.set_fragment(section.map(|h| h.2.as_str()).filter(|a| !a.is_empty()));
            Some(hit(&title, url.to_string(), &section.map(|h| format!("Section: {}", strip_html(&h.1))).unwrap_or_default()))
        })
        .collect()
}


#[cfg(test)]
mod tests {
    use super::*;

    async fn on(files: &[(&str, &str)], query: &str) -> Vec<(String, String)> {
        let open = |url: String| -> BoxFuture<'_, Option<Page>> {
            let page = files.iter().find(|(u, _)| *u == url).map(|(u, b)| Page { url: if *u == "https://d.example/" && files.iter().any(|f| f.0.contains("/en/")) { "https://d.example/en/stable/".into() } else { u.to_string() }, body: b.to_string() });
            Box::pin(async move { page })
        };
        search("d.example", query, &open).await.into_iter().map(|h| (h.title, h.url)).collect()
    }

    #[tokio::test]
    async fn a_sphinx_site_is_searched_through_its_own_index() {
        let new = r#"Search.setIndex({"alltitles":{"Avoiding stutter":[[1,"avoiding-stutter"]],"Physics":[[0,null]]},"docnames":["physics/intro","physics/jitter","class_node"],"titles":["Physics","Jitter and <em>lag</em>","Node"],"terms":{"interpol":[1,2],"physic":[0,1],"optim":2},"titleterms":{"physic":0,"jitter":1}})"#;
        let front = "<!DOCTYPE html><a href=\"physics/intro.html\">Physics</a>";
        let got = on(&[("https://d.example/", front), ("https://d.example/en/stable/searchindex.js", new)], "physics interpolation stutter").await;
        assert_eq!(got[0], ("Jitter and lag".to_string(), "https://d.example/en/stable/physics/jitter.html#avoiding-stutter".to_string()));
        assert_eq!(got.len(), 3);
        // Older ones are written as a program, not as data.
        let old = r#"Search.setIndex({docnames:["a","b"],titles:["A: {x,y:1}","B"],terms:{"true":1,yield:[0,1],kite:0},titleterms:{kite:0}})"#;
        assert_eq!(on(&[("https://d.example/searchindex.js", old)], "kite").await, [("A: {x,y:1}".to_string(), "https://d.example/a.html".to_string())]);
    }

    #[tokio::test]
    async fn other_sites_through_index_map_and_links() {
        let docs = r#"{"docs":[{"location":"guide/#cache","title":"Cache","text":"<p>How the cache is cleaned.</p>"},{"location":"x/","title":"Other","text":"nothing"}]}"#;
        assert_eq!(on(&[("https://d.example/search/search_index.json", docs)], "clean cache").await, [("Cache".to_string(), "https://d.example/guide/#cache".to_string())]);
        let robots = "User-agent: *\nDisallow: /private\nSitemap: https://d.example/maps.xml";
        let index = "<sitemapindex><sitemap><loc>https://d.example/news.xml</loc></sitemap><sitemap><loc>https://d.example/docs.xml</loc></sitemap></sitemapindex>";
        let map = "<urlset><url><loc>https://d.example/learn/water-rocket-nozzle</loc></url><url><loc>https://d.example/private/rocket-nozzle</loc></url><url><loc>https://else.example/rocket-nozzle</loc></url></urlset>";
        let got = on(&[("https://d.example/robots.txt", robots), ("https://d.example/maps.xml", index), ("https://d.example/docs.xml", map)], "rocket nozzle").await;
        assert_eq!(got.iter().map(|g| g.1.as_str()).collect::<Vec<_>>(), ["https://d.example/learn/water-rocket-nozzle"], "neither what robots.txt keeps back nor another site");
        let front = "<html><a href='/docs.html'>Documentation</a><a href=about.html>About</a>";
        let more = "<html><a href=\"partialindex.html\"><b>Partial</b> Indexes</a>";
        assert_eq!(on(&[("https://d.example/", front), ("https://d.example/docs.html", more)], "partial index planner").await[0], ("Partial Indexes".to_string(), "https://d.example/partialindex.html".to_string()));
        assert!(on(&[], "anything").await.is_empty());
    }

    #[test]
    fn robots_rules_are_read_as_written() {
        let r = Rules::read("User-agent: other\nDisallow: /\n\nUser-agent: *\nDisallow: /a\nAllow: /a/b\nDisallow: /*.pdf$");
        assert!(r.allow("https://x.example/") && r.allow("https://x.example/a/b/c") && !r.allow("https://x.example/a/c") && !r.allow("https://x.example/q.pdf") && r.allow("https://x.example/q.pdf.html"));
    }
}
