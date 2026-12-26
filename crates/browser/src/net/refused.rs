//! Why Chrome itself refused to load something, in its own words.
//!
//! A request the browser stops ends as `net::ERR_FAILED`, which says nothing.
//! The reason is a line of the page's log ("... blocked by CORS policy: ...").
//! Chrome keeps that log per document and tells it to whoever turns it on, so
//! it is asked for only once something failed.

use super::super::cdp::{EventFilter, EventStream};
use super::super::session::Page;
use serde_json::{json, Value};

/// One line of a page's log, as Chrome has it (`Log.LogEntry`).
#[derive(Debug, Clone)]
pub struct Line(pub Value);

impl Line {
    fn at(&self, key: &str) -> &str {
        self.0.get(key).and_then(Value::as_str).unwrap_or("")
    }
    /// `error`, `warning`, `info` or `verbose`.
    pub fn level(&self) -> &str {
        self.at("level")
    }
    /// The part of Chrome that says it: `network`, `javascript`, `rendering`, ...
    pub fn source(&self) -> &str {
        self.at("source")
    }
    pub fn text(&self) -> &str {
        self.at("text")
    }
}

/// The log of the document `page` shows, oldest first.
pub async fn log(page: &Page) -> Vec<Line> {
    let mut told: EventStream = page.subscribe(EventFilter::method("Log.entryAdded"));
    // The lines so far come before the answer, and only when it was off.
    if page.send("Log.enable", json!({})).await.is_err() {
        return Vec::new();
    }
    let _ = page.send("Log.disable", json!({})).await;
    let mut out = Vec::new();
    while let Some(ev) = told.try_recv() {
        out.push(Line(ev.params["entry"].clone()));
    }
    out
}

/// The line of `log` that names `url` and says why it was refused, without
/// the address, which whoever asks has.
pub fn why(log: &[Line], url: &str) -> Option<String> {
    let named = format!("'{url}'");
    let line = log.iter().find(|line| line.level() == "error" && line.text().contains(&named))?;
    Some(line.text().replacen(&format!(" at {named}"), "", 1).replace(&named, "it"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_belongs_to_the_address_it_names() {
        let log = [
            "Failed to load resource: net::ERR_FAILED",
            "Access to script at 'file:///w/a.js' from origin 'null' has been blocked by CORS policy: Only http.",
            "Refused to load the script 'https://x.test/b.js' because it violates the policy.",
        ]
        .map(|text| Line(json!({"level": "error", "source": "javascript", "text": text})));
        assert_eq!(why(&log, "file:///w/a.js").unwrap(), "Access to script from origin 'null' has been blocked by CORS policy: Only http.");
        assert_eq!(why(&log, "https://x.test/b.js").unwrap(), "Refused to load the script it because it violates the policy.");
        assert_eq!(why(&log, "file:///w/a"), None);
    }
}
