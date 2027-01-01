//! What went wrong on a page, for whoever drives it.
//!
//! A page whose shader does not compile, or whose script threw, still loads,
//! still answers and still gives a picture. Uncaught exceptions and console
//! errors of a page of this computer are therefore kept until the next result
//! goes back, and stand in it whole. Those of any other page, or of a tab in
//! the background, are noted in the record of all tabs ([`crate::sight`]).
//! Warnings and the rest are `GET /console`'s.

use super::super::cdp::Event;
use super::super::daemon_state::DaemonState;
use super::super::session::Page;
use super::console::console_arg_repr;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// So many are shown, each up to so many characters.
const SHOWN: usize = 3;
const LENGTH: usize = 1200;
/// So many different ones are told apart.
const KEPT: usize = 200;

#[derive(Default)]
struct Tab {
    target: String,
    /// Since the last result, with how often.
    new: Vec<(String, usize)>,
    /// Shown before, of this document.
    told: HashSet<String>,
    /// What Chrome said of its drawing ([`super::drawing`]).
    drawing: HashSet<String>,
    /// Which document of the tab this is.
    document: usize,
}

/// By session.
#[derive(Default)]
struct Errors(Mutex<HashMap<String, Tab>>);

/// Errors of `page` are kept from now on; false if they were already.
pub(super) fn follow(state: &DaemonState, page: &Page) -> bool {
    let errors = state.ext::<Errors>();
    let mut tabs = errors.0.lock().unwrap();
    let new = !tabs.contains_key(page.session_id());
    tabs.entry(page.session_id().to_string()).or_default().target = page.target_id().to_string();
    new
}

pub(super) fn forget(state: &DaemonState) {
    state.ext::<Errors>().0.lock().unwrap().clear();
}

/// The words of an error; `None` for anything else.
fn words(method: &str, event: &Value) -> Option<String> {
    let text = |v: Option<&Value>| v.and_then(Value::as_str).unwrap_or("").to_string();
    if method == "Runtime.consoleAPICalled" {
        let args = || event["args"].as_array().into_iter().flatten().map(console_arg_repr).collect::<Vec<_>>().join(" ");
        return match event["type"].as_str()? {
            "error" => Some(args()),
            "assert" => Some(format!("Assertion failed: {}", args())),
            _ => None,
        };
    }
    let details = event.get("exceptionDetails")?;
    let mut said = text(details.get("text"));
    if let Some(thrown) = details.get("exception") {
        said = format!("{said} {}", if thrown["description"].is_string() { text(thrown.get("description")) } else { console_arg_repr(thrown) });
    }
    // An error of the script's own text has no stack that says where.
    if let (false, Some(url), Some(line)) = (said.contains("\n    at "), details["url"].as_str().filter(|u| !u.is_empty()), details["lineNumber"].as_u64()) {
        said = format!("{said} ({url}:{})", line + 1);
    }
    Some(said.trim().to_string())
}

/// What makes two errors the same: their message and where they were raised,
/// not how that place was reached.
fn same(said: &str) -> &str {
    let Some(at) = said.find("\n    at ") else { return said };
    said[at + 1..].find('\n').map_or(said, |end| &said[..at + 1 + end])
}

pub(super) fn note(state: &DaemonState, event: &Event) {
    let errors = state.ext::<Errors>();
    let mut tabs = errors.0.lock().unwrap();
    let Some(tab) = event.session_id.as_ref().and_then(|s| tabs.get_mut(&s.to_string())) else { return };
    if event.method == "Runtime.executionContextCreated" {
        // Another document: what was wrong with the last one is over.
        let about = &event.params["context"]["auxData"];
        if about["isDefault"] == true && about["frameId"] == tab.target.as_str() {
            tab.new.clear();
            tab.told.clear();
            tab.drawing.clear();
            tab.document += 1;
        }
        return;
    }
    let Some(said) = words(&event.method, &event.params) else { return };
    let target = state.instance().and_then(|i| i.registry().get(&tab.target).map(|t| (i.focused_target() == Some(t.target_id), t.url)));
    if !target.is_some_and(|(here, url)| here && super::super::capture::still::local(&url).is_some()) {
        state.ext::<crate::sight::Record>().error(&tab.target, same(&said));
    }
    match tab.new.iter().position(|(known, _)| same(known) == same(&said)) {
        Some(at) => tab.new[at].1 += 1,
        None if tab.new.len() < KEPT => tab.new.push((said, 1)),
        None => {}
    }
}

/// The errors the focused page reported since they were last asked for, in
/// its words, where it is a page of this computer.
pub async fn since(state: &Arc<DaemonState>) -> Option<String> {
    let inst = state.instance().filter(|i| i.is_alive())?;
    let page = inst.focused_page().await.ok()?;
    let url = super::focused_url(&inst);
    let ours = super::super::capture::still::local(&url).is_some();
    // Behind an open dialog the page answers nothing; what it said is known.
    let answers = super::super::input::pending_dialog(state, &inst).is_none();
    if ours && answers && follow(state, &page) {
        // What it said so far comes again.
        let _ = tokio::time::timeout(Duration::from_secs(1), page.send("Runtime.enable", Value::Null)).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    if ours && answers {
        let errors = state.ext::<Errors>();
        let known = errors.0.lock().unwrap().get(page.session_id()).map(|tab| (tab.document, tab.drawing.clone()));
        if let Some((document, mut seen)) = known {
            let faults = super::drawing::faults(&page, &mut seen).await;
            let mut tabs = errors.0.lock().unwrap();
            if let Some(tab) = tabs.get_mut(page.session_id()).filter(|tab| tab.document == document) {
                tab.drawing = seen;
                for said in faults {
                    // The page may have asked the compiler itself.
                    let words = said.splitn(3, ": ").nth(2).unwrap_or(&said);
                    let all_in = |known: &String| words.lines().filter(|l| !l.starts_with("line ")).all(|l| known.contains(l));
                    if !tab.new.iter().map(|(known, _)| known).chain(&tab.told).any(all_in) {
                        state.push_console(serde_json::json!({"kind": "browser", "type": "error", "args": [said], "timestamp": null}));
                        tab.new.push((said, 1));
                    }
                }
            }
        }
    }
    // What came with the answer has been noted.
    tokio::time::sleep(Duration::from_millis(5)).await;
    let errors = state.ext::<Errors>();
    let mut tabs = errors.0.lock().unwrap();
    let tab = tabs.get_mut(page.session_id())?;
    let new = std::mem::take(&mut tab.new);
    if new.is_empty() {
        return None;
    }
    if !ours {
        return None;
    }
    let said = tell(&new, &mut tab.told);
    drop(tabs);
    super::report_provenance(state, "GET /console", vec![url]);
    Some(said)
}

fn tell(new: &[(String, usize)], told: &mut HashSet<String>) -> String {
    let mut out = String::from("Errors this page reported since the last call, in its own words:");
    for (said, times) in new.iter().take(SHOWN) {
        // Shown before, its beginning is enough to know it by.
        let again = !told.insert(same(said).to_string());
        let whole = if again { said.lines().next().unwrap_or("") } else { said };
        let mut part: String = whole.chars().take(if again { 200 } else { LENGTH }).collect();
        if part.len() < whole.len() {
            part.push_str(" ... (`console` shows the rest)");
        }
        let how = match (again, times) {
            (false, 1) => String::new(),
            (false, n) => format!(" ({n} times)"),
            (true, n) => format!(" (as before, {n} more)"),
        };
        out.push_str(&format!("\n  {}{how}", part.replace('\n', "\n  ")));
    }
    if new.len() > SHOWN {
        out.push_str(&format!("\n({} more: `console` shows them)", new.len() - SHOWN));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_error_is_told_whole_once_and_then_by_its_first_line() {
        let mut told = HashSet::new();
        let new: Vec<(String, usize)> = ["Shader Error 0\nERROR: 0:7: 'uTime' : undeclared identifier", "b", "c", "d", "e"].iter().map(|s| (s.to_string(), 2)).collect();
        let first = tell(&new, &mut told);
        assert!(first.contains("\n  Shader Error 0\n  ERROR: 0:7: 'uTime' : undeclared identifier (2 times)") && first.ends_with("(2 more: `console` shows them)"), "{first}");
        assert!(tell(&new[..1], &mut told).ends_with("\n  Shader Error 0 (as before, 2 more)"));
        let by = |way: &str| format!("TypeError: x\n    at f (a.js:1:2)\n    at {way}");
        assert!(same(&by("g")) == same(&by("h")) && same(&by("g")).ends_with("(a.js:1:2)"));
        assert!(tell(&[("x".repeat(5000), 1)], &mut told).len() < 1400);
    }

    #[test]
    fn only_errors_count_and_say_where_they_are() {
        let log = |kind: &str| json!({"type": kind, "args": [{"type": "string", "value": "no"}, {"type": "number", "value": 7}]});
        assert_eq!(words("Runtime.consoleAPICalled", &log("error")).as_deref(), Some("no 7"));
        assert_eq!(words("Runtime.consoleAPICalled", &log("warning")), None);
        let thrown = json!({"exceptionDetails": {"text": "Uncaught", "url": "http://a/x.js", "lineNumber": 11, "exception": {"type": "object", "description": "SyntaxError: Unexpected token '}'"}}});
        assert_eq!(words("Runtime.exceptionThrown", &thrown).as_deref(), Some("Uncaught SyntaxError: Unexpected token '}' (http://a/x.js:12)"));
    }
}
