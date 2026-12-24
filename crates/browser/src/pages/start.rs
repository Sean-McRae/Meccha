//! The start screen: what an empty tab of Meccha's shows until the first
//! page.
//!
//! The tab stays `about:blank`, so there is nothing in the history, on the
//! network or in a HAR, and the first navigation leaves nothing of it. The
//! screen is one style sheet of the document (`start/start.css`, pictures
//! inlined): no element, text or script that the agent could read, and it
//! applies only while the body is empty, so a page written into the tab
//! stands alone. The agent's pictures are taken without it ([`without`]), and
//! the tab's title, there for the person, is not told ([`is_title`]).
//!
//! Only tabs the engine opens get it; a site's own new tabs are the site's.

use super::super::session::{BrowserInstance, Page};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::json;
use std::future::Future;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

const TITLE: &str = "Meccha";
/// A tab that does not answer has something else to do than to look empty.
const PATIENCE: Duration = Duration::from_secs(2);

/// The style sheet, whole.
static SHEET: LazyLock<String> = LazyLock::new(|| {
    let words = |name: &str, line: &str| {
        STANDARD.encode(include_str!("start/words.svg").trim().replace("NAME", name).replace("LINE", line))
    };
    include_str!("start/start.css")
        .replace("WORDS_ON_LIGHT", &words("#0b132b", "#57606a"))
        .replace("WORDS_ON_DARK", &words("#f8fafc", "#94a3b8"))
        .replace("MASCOT", &STANDARD.encode(include_bytes!("start/mascot.webp")))
});

/// Whether `title` is the start screen's, not a page's.
pub fn is_title(url: &str, title: &str) -> bool {
    url == "about:blank" && title == TITLE
}

async fn run(page: &Page, js: &str) -> bool {
    let r = page.send_timeout("Runtime.evaluate", json!({"expression": js, "returnByValue": true}), PATIENCE).await;
    r.is_ok_and(|r| r.pointer("/result/value").is_some_and(|v| v == true))
}

/// Put it on if the tab is still empty. `at_once`: without its entrance.
async fn put_on(page: &Page, at_once: bool) {
    let js = format!(
        "(() => {{ const d = document;
if (location.href !== 'about:blank' || !d.body || d.body.childNodes.length || d.adoptedStyleSheets.length) return false;
const s = new CSSStyleSheet(); s.replaceSync({});
d.adoptedStyleSheets = [s]; d.title = {};
if ({at_once}) d.getAnimations({{subtree: true}}).forEach((a) => a.finish());
return true; }})()",
        json!(*SHEET),
        json!(TITLE),
    );
    run(page, &js).await;
}

/// Show it in a tab the engine has opened.
pub async fn show(instance: &Arc<BrowserInstance>, target_id: &str) {
    if let Ok(page) = instance.page(target_id).await {
        put_on(&page, false).await;
    }
}

/// Do `look`, a picture of the tab for the agent, without the start screen.
pub async fn without<T>(page: Option<&Page>, look: impl Future<Output = T>) -> T {
    let shown = match page.filter(|p| p.info().is_some_and(|t| t.url == "about:blank")) {
        Some(p) => run(p, &format!("document.title === '{TITLE}' && document.adoptedStyleSheets.length > 0 && (document.adoptedStyleSheets = [], true)")).await.then_some(p),
        None => None,
    };
    let r = look.await;
    if let Some(p) = shown {
        put_on(p, true).await;
    }
    r
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::control::testkit::{act, chrome, config, daemon, fixture_server, get, post};
    use crate::control::{stop, Daemon, ProfileNaming};
    use crate::dispatch::{Body, Request};
    use serde_json::Value;
    use std::time::Instant;

    async fn page(d: &Daemon) -> Page {
        d.state.instance().unwrap().focused_page().await.unwrap()
    }

    /// Colours in what the window shows, asked for behind the engine's back.
    async fn colours(p: &Page) -> usize {
        let r = p.send("Page.captureScreenshot", json!({"format": "png"})).await.unwrap();
        distinct(&STANDARD.decode(r["data"].as_str().unwrap()).unwrap())
    }

    fn distinct(picture: &[u8]) -> usize {
        let p = crate::capture::img::open(picture).unwrap().rgb();
        p.data.chunks(3).collect::<std::collections::HashSet<_>>().len()
    }

    async fn shows(p: &Page) -> bool {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if colours(p).await > 500 {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_person_sees_it_and_the_agent_an_empty_tab() {
        let Some(chrome) = chrome() else { return };
        let base = fixture_server().await;
        let data = tempfile::tempdir().unwrap();
        let d = daemon(config(&chrome, data.path()), ProfileNaming::Process);
        let (st, r) = post(&d, "/start", None, json!({"har": data.path().join("x.har")})).await;
        assert_eq!(st, 200, "{r}");
        let p = page(&d).await;
        assert!(shows(&p).await);
        assert_eq!(p.evaluate("[document.title, location.href, document.body.childNodes.length, history.length]").await.unwrap(), json!(["Meccha", "about:blank", 0, 1]));

        let (_, s) = get(&d, "/state", None, &[]).await;
        assert!(s["url"] == "about:blank" && !s.to_string().contains("Meccha"), "{s}");
        let (_, s) = get(&d, "/state", None, &[("lite", "1")]).await;
        assert!(!s.to_string().contains("Meccha"), "{s}");
        let (_, s) = get(&d, "/tabs", None, &[]).await;
        assert!(!s.to_string().contains("Meccha"), "{s}");
        for fresh in ["0", "1"] {
            let r = d.call(Request::get("/shot").with_query("fresh", fresh)).await;
            let Body::Json(v) = &r.body else { panic!("{:?}", r.status) };
            assert_eq!(distinct(&std::fs::read(v["path"].as_str().unwrap()).unwrap()), 1, "{v}");
            assert!(shows(&p).await, "back");
        }

        // The first page has nothing of it, before it or behind it.
        let (st, r) = act(&d, None, "navigate", json!({"url": format!("{base}/normal.html")})).await;
        assert_eq!(st, 200, "{r}");
        let r = p.evaluate("[document.adoptedStyleSheets.length, document.title === 'Meccha', performance.getEntriesByType('resource').filter((e) => e.name.startsWith('data:')).length]").await.unwrap();
        assert_eq!(r, json!([0, false, 0]));
        stop::kill_session_bounded(&d.state, 10.0).await;
        let har = std::fs::read_to_string(data.path().join("x.har")).unwrap_or_default();
        assert!(!har.contains("Meccha") && !har.contains("about:blank") && !har.contains("data:image"), "{har}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn what_a_site_or_the_agent_puts_in_a_tab_is_theirs() {
        let Some(chrome) = chrome() else { return };
        let base = fixture_server().await;
        let data = tempfile::tempdir().unwrap();
        let d = daemon(config(&chrome, data.path()), ProfileNaming::Process);
        post(&d, "/start", None, json!({})).await;
        let inst = d.state.instance().unwrap();
        let p = page(&d).await;
        assert!(shows(&p).await);
        p.evaluate("document.body.textContent = 'x'").await.unwrap();
        assert!(colours(&p).await < 300, "a page written into the tab");

        act(&d, None, "navigate", json!({"url": format!("{base}/normal.html")})).await;
        let js = json!({"expression": "void open('about:blank')", "userGesture": true});
        p.send("Runtime.evaluate", js).await.unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        let popup = loop {
            if let Some(t) = inst.targets().into_iter().find(|t| t.is_page() && t.target_id != p.target_id()) {
                break inst.page(&t.target_id).await.unwrap();
            }
            assert!(Instant::now() < end, "no popup");
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        // A tab of the engine's beside it.
        let own = inst.new_page(None).await.unwrap();
        crate::net::on_tab_created(&d.state, own.target_id(), "about:blank").await;
        let sheets = "document.adoptedStyleSheets.length + document.title";
        assert_eq!(own.evaluate(sheets).await.unwrap(), Value::from("1Meccha"));
        assert_eq!(popup.evaluate(sheets).await.unwrap(), Value::from("0"));
        stop::kill_session_bounded(&d.state, 10.0).await;
    }

    #[test]
    fn it_needs_nothing_from_outside() {
        let s = SHEET.as_str();
        assert!(!["http", "MASCOT", "WORDS_ON", "@import"].iter().any(|x| s.contains(x)));
        assert!(s.contains("prefers-color-scheme: dark") && s.contains("prefers-reduced-motion: no-preference"));
    }
}
