//! A search made like a person makes one: an ordinary search page opened in
//! a browser of Meccha's own, and its list of results read.
//!
//! The browser is apart from the one the model drives: hidden, without
//! logins and pictures, kept warm for a while. It does not hide that a
//! program drives it. A page that asks for a proof of being human, a sign-in
//! or a consent, or that refuses, is left alone for the day and the next one
//! is asked; nobody's check is got round. One search at a time per site.

use super::backends::{encode_component, short_duration, with_health};
use super::rank::{self, SearchHit};
use super::SearchQuery;
use crate::live::web::Web;
use crate::browser::launch::{self, LaunchConfig, ProfileMode};
use crate::browser::session::{Browser, NavigateOptions, Page, WaitUntil};
use futures_util::stream::{FuturesUnordered, StreamExt};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};
use tokio::time::Instant;

/// One search page. `own` is what the addresses of its results look like
/// when they are pages of the site itself.
#[derive(Debug)]
pub struct Site {
    pub name: &'static str,
    host: &'static str,
    address: &'static str,
    own: Option<&'static str>,
    busy: AtomicBool,
}

static GENERAL: [Site; 5] = [
    Site { name: "bing page", host: "bing.com", address: "https://www.bing.com/search?q=", own: None, busy: AtomicBool::new(false) },
    Site { name: "duckduckgo page", host: "duckduckgo.com", address: "https://html.duckduckgo.com/html/?q=", own: None, busy: AtomicBool::new(false) },
    Site { name: "brave page", host: "search.brave.com", address: "https://search.brave.com/search?q=", own: None, busy: AtomicBool::new(false) },
    Site { name: "google page", host: "google.com", address: "https://www.google.com/search?q=", own: None, busy: AtomicBool::new(false) },
    Site { name: "mojeek page", host: "mojeek.com", address: "https://www.mojeek.com/search?q=", own: None, busy: AtomicBool::new(false) },
];

/// Sites that search themselves: asked when the search names them.
static THEMSELVES: [Site; 2] = [
    Site { name: "youtube page", host: "youtube.com", address: "https://www.youtube.com/results?search_query=", own: Some(r"^/watch\?"), busy: AtomicBool::new(false) },
    Site { name: "github page", host: "github.com", address: "https://github.com/search?type=repositories&q=", own: Some(r"^/(?!search|topics|sponsors|orgs|marketplace|features)[^/?]+/[^/?]+$"), busy: AtomicBool::new(false) },
];

const DEADLINE: Duration = Duration::from_secs(28);
/// How long one page may take to show results.
const ONE_PAGE: Duration = Duration::from_secs(24);
/// Silence after which the next page is asked beside the first.
const HEDGE: Duration = Duration::from_secs(6);
const LEFT_ALONE: Duration = Duration::from_secs(20 * 3600);
/// Unused this long, the browser is closed.
const WARM: Duration = Duration::from_secs(300);

const READ: &str = include_str!("lookup.js");

#[derive(Debug, Default)]
pub struct Answer {
    pub lists: Vec<Vec<SearchHit>>,
    pub used: Vec<String>,
    pub problems: Vec<String>,
    /// Pages with results on the subject.
    pub good: usize,
}

fn config() -> LaunchConfig {
    let mut config = LaunchConfig { headless: Some(true), profile: ProfileMode::Temporary, extensions: false, plain: true, further: true, user_agent: None, ..LaunchConfig::from_env() };
    config.extra_args.push("--blink-settings=imagesEnabled=false".into());
    config
}

/// Whether there is a browser to search with.
pub fn possible() -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    !cfg!(test) && *FOUND.get_or_init(|| launch::find_chrome(LaunchConfig::from_env().chrome_path.as_deref()).is_ok())
}

fn browser() -> Arc<Browser> {
    static OWN: OnceLock<Arc<Browser>> = OnceLock::new();
    OWN.get_or_init(|| Browser::new(config())).clone()
}

/// Close the browser once nobody has searched for a while.
fn close_later() {
    static USES: AtomicUsize = AtomicUsize::new(0);
    let use_ = USES.fetch_add(1, Ordering::SeqCst) + 1;
    tokio::spawn(async move {
        tokio::time::sleep(WARM).await;
        if USES.load(Ordering::SeqCst) == use_ {
            let _ = browser().shutdown().await;
        }
    });
}

/// The pages to ask, in order: the named sites' own, else the general ones.
fn sites_for(search: &SearchQuery) -> Vec<(&'static Site, String)> {
    let is = |site: &Site, d: &str| d == site.host || d.ends_with(&format!(".{}", site.host));
    let mut out: Vec<(&'static Site, String)> = THEMSELVES.iter().filter(|s| search.allowed.iter().any(|d| is(s, d))).map(|s| (s, search.text.clone())).collect();
    let words = search.with_sites();
    out.extend(GENERAL.iter().map(|s| (s, words.clone())));
    out
}

/// A site in use by one search; free again when dropped. The mark is the
/// site's own and needs no lock, so taking and dropping it can never wait.
struct Claim(&'static AtomicBool);

impl Claim {
    fn of(site: &'static Site) -> Option<Claim> {
        site.busy.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok().then(|| Claim(&site.busy))
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// A tab that closes with the search, also when that is no longer awaited.
struct Tab(Page, &'static str, Option<Arc<Web>>);

impl Drop for Tab {
    fn drop(&mut self) {
        let (page, place, web) = (self.0.clone(), self.1, self.2.take());
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if let Some(web) = web {
                    web.pictured(place, &page).await;
                }
                page.close().await
            });
        }
    }
}

enum Seen {
    Results(Vec<SearchHit>),
    /// It wants a proof, a sign-in or nothing to do with programs.
    Refused(String),
    Failed(String),
    /// The browser itself does not open, which is no page's fault.
    NoBrowser(String),
}

/// What a page without results says about itself, if it is no result page.
fn refusal(seen: &Value) -> Option<String> {
    let status = seen["status"].as_u64().unwrap_or(200);
    if matches!(status, 401 | 403 | 418 | 429 | 503) {
        return Some(format!("refused (HTTP {status})"));
    }
    let said = format!("{} {}", seen["title"].as_str().unwrap_or(""), seen["text"].as_str().unwrap_or("")).to_lowercase();
    let host = super::host_of(seen["at"].as_str().unwrap_or(""));
    let has = |marks: &[&str]| marks.iter().any(|m| said.contains(m));
    if has(&["captcha", "are you a robot", "not a robot", "unusual traffic", "one last step", "verify you are human", "made by a human", "bots use", "just a moment", "solve the challenge", "security check"]) {
        return Some("asks for a proof of being human".into());
    }
    if ["consent.", "accounts.", "login."].iter().any(|h| host.starts_with(h)) || has(&["before you continue to"]) {
        return Some("asks for a sign-in or consent".into());
    }
    None
}

fn hits(site: &Site, seen: &Value) -> Vec<SearchHit> {
    let text = |v: &Value| v.as_str().unwrap_or("").trim().to_string();
    seen["results"].as_array().into_iter().flatten().enumerate()
        .map(|(i, r)| SearchHit { title: text(&r["title"]), url: text(&r["url"]), snippet: text(&r["about"]), date: None, backend: site.name.into(), position: i + 1 })
        .filter(|h| h.url.starts_with("http"))
        .collect()
}

async fn ask(site: &'static Site, words: &str) -> Seen {
    let began = Instant::now();
    let failed = |e: String| Seen::Failed(super::shorten(e.lines().next().unwrap_or(""), 90));
    let instance = match browser().start().await {
        Ok(instance) => instance,
        Err(e) => return Seen::NoBrowser(super::shorten(e.to_string().lines().next().unwrap_or(""), 160)),
    };
    close_later();
    let mut tab = match instance.new_page(None).await {
        Ok(page) => Tab(page, site.host, None),
        Err(e) => return failed(e.to_string()),
    };
    let address = format!("{}{}", site.address, encode_component(words, true));
    let arrive = NavigateOptions { wait_until: WaitUntil::Commit, nav_timeout: Some(ONE_PAGE), ..Default::default() };
    if let Err(e) = tab.0.navigate_with(&address, arrive).await {
        return if began.elapsed() + Duration::from_secs(1) > ONE_PAGE { Seen::Failed("timed out".into()) } else { failed(e.to_string()) };
    }
    // From here on there is something to see.
    tab.2 = crate::live::web::now();
    let read = format!("{}({})", READ.trim().trim_end_matches(';'), json!(site.own));
    let mut last = 0;
    while began.elapsed() < ONE_PAGE {
        // The results are waited for, not the page.
        if let Ok(seen) = tab.0.evaluate(&read).await {
            let count = seen["results"].as_array().map_or(0, Vec::len);
            let done = seen["done"] == "complete";
            if count > 0 && count == last && (count > 2 || done) {
                return Seen::Results(hits(site, &seen));
            }
            if count < 3 {
                if let Some(why) = refusal(&seen) {
                    return Seen::Refused(why);
                }
            }
            last = count;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    if last > 0 { Seen::Failed("too few results".into()) } else { Seen::Failed("showed no results in time".into()) }
}

/// Whether a list is about the question: a page may answer a program with
/// anything that shares one word with it.
fn about(found: &[SearchHit], terms: &[String]) -> bool {
    found.iter().filter(|h| rank::coverage(&h.text(), terms) > 0.5).count() >= found.len().min(2)
}

/// Search with the pages, one after the other; the next begins when one
/// fails, misses the point or is silent for long.
pub async fn look(search: &SearchQuery) -> Answer {
    let mut answer = Answer::default();
    let now = SystemTime::now();
    let mut queue: VecDeque<(&'static Site, String)> = VecDeque::new();
    for (site, words) in sites_for(search) {
        match with_health(|h| h.page_rest(site.name, now)) {
            Some((left, why)) => answer.problems.push(format!("{} skipped ({why}; asked again in {})", site.name, short_duration(left))),
            None => queue.push_back((site, words)),
        }
    }
    let terms = rank::content_terms(&search.text);
    let began = Instant::now();
    let mut running = FuturesUnordered::new();
    let mut last_start = began;
    while began.elapsed() < DEADLINE && !(queue.is_empty() && running.is_empty()) {
        if running.is_empty() || last_start.elapsed() >= HEDGE {
            // A page another search is using is not waited for if one is free.
            if let Some((i, claim)) = (0..queue.len()).find_map(|i| Some((i, Claim::of(queue[i].0)?))) {
                let (site, words) = queue.remove(i).expect("in the queue");
                last_start = Instant::now();
                running.push(async move {
                    let seen = ask(site, &words).await;
                    drop(claim);
                    (site, seen)
                });
            }
        }
        let step = Duration::from_millis(if running.is_empty() { 250 } else { 500 });
        let Ok(Some((site, seen))) = tokio::time::timeout(step, running.next()).await else {
            if running.is_empty() {
                tokio::time::sleep(step).await;
            }
            continue;
        };
        match seen {
            Seen::Results(found) => {
                let found: Vec<SearchHit> = found.into_iter().filter(|h| search.admits(&h.url)).collect();
                crate::live::web::found(site.host, &found);
                let good = !found.is_empty() && (site.own.is_some() || about(&found, &terms));
                answer.used.push(format!("{} ({}{})", site.name, found.len(), if good { "" } else { ", off topic" }));
                if good {
                    answer.lists = vec![found];
                    answer.good = 1;
                    break;
                }
                answer.lists.push(found);
            }
            Seen::Refused(why) => {
                with_health(|h| h.rest_page(site.name, &why, now + LEFT_ALONE));
                answer.problems.push(format!("{} blocked ({why})", site.name));
            }
            Seen::NoBrowser(why) => {
                answer.problems.push(format!("no browser to search with ({why})"));
                break;
            }
            Seen::Failed(why) => {
                with_health(|h| h.rest_page(site.name, &why, now + Duration::from_secs(3600)));
                answer.problems.push(format!("{} failed ({why})", site.name));
            }
        }
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_goes_to_the_named_site_or_to_the_general_ones() {
        let ask = |allowed: &[&str]| {
            let allowed: Vec<String> = allowed.iter().map(|s| s.to_string()).collect();
            sites_for(&SearchQuery::parse("wheel truing", &allowed, &[])).into_iter().map(|(s, w)| format!("{}: {w}", s.name)).collect::<Vec<_>>()
        };
        assert_eq!(ask(&["youtube.com"])[..2], ["youtube page: wheel truing", "bing page: wheel truing site:youtube.com"]);
        assert_eq!(ask(&["sheldonbrown.com"])[0], "bing page: wheel truing site:sheldonbrown.com");
        let all = ask(&[]);
        assert_eq!((all.len(), all[0].as_str()), (GENERAL.len(), "bing page: wheel truing"));
    }

    #[test]
    fn a_check_is_a_refusal_and_not_an_answer() {
        let seen = |status: u64, at: &str, text: &str| refusal(&json!({"status": status, "at": at, "title": "", "text": text}));
        assert!(seen(429, "https://a.example/", "").unwrap().contains("429"));
        assert!(seen(200, "https://a.example/", "Our systems have detected unusual traffic").unwrap().contains("human"));
        assert!(seen(200, "https://consent.a.example/x", "Hello").unwrap().contains("sign-in"));
        assert_eq!(seen(200, "https://a.example/", "Loading"), None);
        let hit = |title: &str| SearchHit { title: title.into(), url: "https://a.example/x".into(), snippet: String::new(), date: None, backend: String::new(), position: 1 };
        let terms = rank::content_terms("lime mortar mix ratio");
        assert!(!about(&[hit("Lime scooters"), hit("Lime (fruit)"), hit("How to mix lime mortar")], &terms));
        assert!(about(&[hit("Lime mortar mix"), hit("Lime"), hit("The ratio of a lime mortar")], &terms));
        let one = Claim::of(&THEMSELVES[0]).unwrap();
        assert!(Claim::of(&THEMSELVES[0]).is_none(), "one search at a time per site");
        drop(one);
        assert!(Claim::of(&THEMSELVES[0]).is_some());
        assert!(config().plain && config().headless == Some(true));
    }
}
