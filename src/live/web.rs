//! What Meccha searches for and reads on the web, for whoever looks on: the
//! `web` line of docs/LIVE.md.
//!
//! The work says what it does as it does it and waits for nothing: a line
//! goes to the thread that writes, and files and pictures are made beside
//! the work. Where nobody looks on, nothing is made at all.

use super::{lock, view};
use crate::browser::session::Page;
use crate::research::rank::{Ranked, SearchHit};
use crate::tools::{ToolContext, ToolOutcome};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// One search, or one page that is read.
pub(crate) struct Web {
    /// What every line of it says: which one it is and what it is about.
    about: Map<String, Value>,
    /// The folder of the session.
    dir: PathBuf,
    /// The addresses that have been shown.
    told: Mutex<HashSet<String>>,
    /// The results as the model gets them.
    last: Mutex<Option<Value>>,
}

tokio::task_local! {
    static NOW: Option<Arc<Web>>;
}

/// Run a search or a read that says how far it is.
pub(crate) async fn watched<T>(web: Option<Arc<Web>>, work: impl Future<Output = T>) -> T {
    NOW.scope(web, work).await
}

/// The one this work belongs to, if somebody looks on.
pub(crate) fn now() -> Option<Arc<Web>> {
    NOW.try_with(Clone::clone).ok().flatten()
}

/// Results have come in from `place`.
pub(crate) fn found(place: &str, hits: &[SearchHit]) {
    if let Some(web) = now() {
        let new: Vec<Value> = {
            let mut told = lock(&web.told);
            hits.iter().filter(|hit| told.insert(hit.url.clone())).map(|hit| result(&hit.title, &hit.url, &hit.snippet)).collect()
        };
        web.say("found", json!({"place": place, "results": new}));
    }
}

/// These results, in this order, are the answer.
pub(crate) fn answered(ranked: &[Ranked]) {
    if let Some(web) = now() {
        *lock(&web.last) = Some(ranked.iter().map(|hit| result(&hit.title, &hit.url, &hit.snippet)).collect());
    }
}

fn result(title: &str, url: &str, text: &str) -> Value {
    json!({"title": crate::research::shorten(title, 200), "url": url, "text": crate::research::shorten(text, 300)})
}

/// The text of a page in the order it stands there, cut where what the model
/// was given begins and ends. `taken` counts in chars.
fn parts(text: &str, mut taken: Vec<(usize, usize)>) -> Vec<Value> {
    taken.sort_unstable();
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut spans = taken.into_iter().peekable();
    for (at, c) in text.chars().enumerate() {
        while spans.peek().is_some_and(|(_, end)| *end <= at) {
            spans.next();
        }
        let is_taken = spans.peek().is_some_and(|(start, _)| *start <= at);
        match out.last_mut() {
            Some((part, same)) if *same == is_taken => part.push(c),
            _ => out.push((c.to_string(), is_taken)),
        }
    }
    out.into_iter().map(|(text, taken)| json!({"text": text, "taken": taken})).collect()
}

impl Web {
    fn begin(ctx: &ToolContext, state: &str, what: Value) -> Option<Arc<Web>> {
        if !super::on() {
            return None;
        }
        let (agent, in_call) = view::whose(ctx);
        let mut about = Map::new();
        about.insert("type".into(), "web".into());
        about.insert("id".into(), format!("web_{}", uuid::Uuid::new_v4().simple()).into());
        about.insert("tool_use_id".into(), Some(&ctx.call).filter(|call| !call.is_empty()).cloned().into());
        about.insert("agent_id".into(), agent.into());
        about.insert("in_call".into(), in_call.into());
        if let Value::Object(what) = what {
            about.extend(what);
        }
        let web = Arc::new(Web { about, dir: ctx.session_dir.clone(), told: Mutex::default(), last: Mutex::default() });
        web.say(state, json!({}));
        Some(web)
    }

    /// A search begins.
    pub(crate) fn search(ctx: &ToolContext, query: &str) -> Option<Arc<Web>> {
        Web::begin(ctx, "asked", json!({"kind": "search", "query": query}))
    }

    /// A page is opened; `wanted` is what is looked for in it.
    pub(crate) fn page(ctx: &ToolContext, url: &str, wanted: &str) -> Option<Arc<Web>> {
        Web::begin(ctx, "opening", json!({"kind": "page", "url": url, "wanted": wanted}))
    }

    fn say(&self, state: &str, more: Value) {
        let mut line = self.about.clone();
        line.insert("state".into(), state.into());
        if let Value::Object(more) = more {
            line.extend(more);
        }
        super::emit(Value::Object(line));
    }

    /// The page is here: `text` as it was got, and which parts of it the
    /// model was given.
    pub(crate) fn read(self: &Arc<Self>, title: Option<String>, url: String, text: String, taken: Vec<(usize, usize)>) {
        let web = self.clone();
        tokio::task::spawn_blocking(move || {
            let page = json!({"url": url, "title": title, "parts": parts(&text, taken)});
            let dir = web.dir.join("views");
            let path = dir.join(format!("{}.json", web.about["id"].as_str().unwrap_or("web")));
            let kept = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, page.to_string())).is_ok();
            web.say("read", json!({"title": page["title"], "at": page["url"], "page": kept.then_some(path)}));
        });
    }

    /// It is over, one way or the other.
    pub(crate) fn over(&self, outcome: &ToolOutcome) {
        let results = lock(&self.last).take();
        let note = outcome.output.lines().next().filter(|_| outcome.is_error).map(|line| crate::research::shorten(line, 300));
        self.say(if outcome.is_error { "failed" } else { "done" }, json!({"results": results, "note": note}));
    }

    /// `page` as it looks now, where Meccha's own browser has it open. The
    /// search does not wait for this: it has what it wanted from the page.
    pub(crate) async fn pictured(&self, place: &str, page: &Page) {
        let asked = json!({"format": "jpeg", "quality": 80, "captureBeyondViewport": false});
        let Ok(answer) = page.send_timeout("Page.captureScreenshot", asked, Duration::from_secs(5)).await else { return };
        let Some(data) = answer["data"].as_str() else { return };
        let Some((kind, width, height)) = crate::tools::picture::info(data) else { return };
        if let Some(path) = view::keep(&self.dir, kind, data) {
            self.say("picture", json!({"place": place, "path": path, "width": width, "height": height}));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_cut_where_the_model_was_given_something() {
        let of = |text: &str, taken: &[(usize, usize)]| parts(text, taken.to_vec()).iter().map(|part| format!("{}{}", if part["taken"] == true { "+" } else { "-" }, part["text"].as_str().unwrap())).collect::<Vec<_>>();
        assert_eq!(of("Übers Meer", &[(6, 10), (0, 2)]), ["+Üb", "-ers ", "+Meer"]);
        assert_eq!(of("abcdef", &[(1, 4), (2, 5)]), ["-a", "+bcde", "-f"]);
        assert_eq!(of("abc", &[]), ["-abc"]);
        assert_eq!(of("abc", &[(0, 99)]), ["+abc"]);
        assert!(of("", &[(0, 1)]).is_empty());
    }

    #[tokio::test]
    async fn without_anybody_looking_on_nothing_is_said() {
        assert!(now().is_none());
        found("a place", &[]);
        assert!(watched(None, async { now().is_none() }).await);
    }
}
