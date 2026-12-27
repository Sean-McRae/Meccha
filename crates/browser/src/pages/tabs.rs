//! `GET /tabs` (browser-use `get_tabs`): every tab in the
//! order the engine learned of it, `tab_id` = the last 4 characters of the
//! target id, `url` cut to 90 characters and `title` to 60.

use super::super::daemon_state::DaemonState;
use super::super::dispatch::{Request, Response};
use super::super::net::{self, no_session, report_provenance, ReadResult};
use super::super::pyfmt;
use super::super::session::{tab_id, BrowserInstance};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

/// browser-use `is_new_tab_page`.
pub fn is_new_tab_page(url: &str) -> bool {
    matches!(
        url,
        "about:blank"
            | "chrome://new-tab-page/"
            | "chrome://new-tab-page"
            | "chrome://newtab/"
            | "chrome://newtab"
    )
}

/// browser-use `SessionManager._targets` order for tabs: the order the
/// engine learned of them (the core's registry is keyed, not ordered).
#[derive(Clone, Default)]
pub struct TabOrder(Arc<Mutex<Vec<String>>>);

impl TabOrder {
    /// The tabs that exist when the session starts.
    pub fn seed(&self, instance: &BrowserInstance) {
        let mut v = self.0.lock().unwrap();
        for t in instance.targets() {
            if t.is_page() && !v.contains(&t.target_id) {
                v.push(t.target_id);
            }
        }
    }
    pub fn push(&self, target_id: &str) {
        let mut v = self.0.lock().unwrap();
        if !v.iter().any(|t| t == target_id) {
            v.push(target_id.to_string());
        }
    }
    pub fn remove(&self, target_id: &str) {
        self.0.lock().unwrap().retain(|t| t != target_id);
    }
    pub fn ids(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

/// browser-use `TabInfo` (the fields `/tabs` reads).
#[derive(Debug, Clone, PartialEq)]
pub struct TabInfo {
    pub target_id: String,
    pub url: String,
    pub title: String,
}

/// browser-use `get_tabs`: page targets in engine order with its title
/// rules (new-tab pages untitled, an untitled `chrome://` page titled by
/// its URL, an untitled PDF by its file name).
pub fn get_tabs(instance: &BrowserInstance, order: Option<&TabOrder>) -> Vec<TabInfo> {
    let mut pages: Vec<_> = instance
        .targets()
        .into_iter()
        .filter(|t| t.is_page() && instance.at_hand(t))
        .collect();
    if let Some(order) = order {
        let ids = order.ids();
        let rank = |id: &str| ids.iter().position(|x| x == id).unwrap_or(usize::MAX);
        pages.sort_by_key(|t| rank(&t.target_id));
    }
    pages
        .into_iter()
        .map(|t| {
            let url = t.url;
            let mut title = t.title;
            if is_new_tab_page(&url) {
                title = String::new();
            } else if url.starts_with("chrome://") && title.is_empty() {
                title = url.clone();
            }
            if title.is_empty() && (url.ends_with(".pdf") || url.contains("pdf")) {
                let path = super::super::net::downloads::urlparse_path(&url);
                let filename = path.rsplit('/').next().unwrap_or("");
                if !filename.is_empty() {
                    title = filename.to_string();
                }
            }
            TabInfo {
                target_id: t.target_id,
                url,
                title,
            }
        })
        .collect()
}

///
/// The contract builds the whole browser state (`get_browser_state_summary`) and
/// lists its tabs; that build is the state hook's ([`net::set_state_hook`])
/// when the dom package/the control package installed one, else only the net package's part of it runs
/// ([`net::on_browser_state_request`]).
pub async fn tabs(state: Arc<DaemonState>, _req: Request) -> ReadResult {
    let Some(inst) = state.instance() else {
        return Ok(no_session());
    };
    net::build_browser_state(&state).await?;
    let order = net::session_net(&state).map(|n| n.tabs.clone());
    let mut tabs = get_tabs(&inst, order.as_ref());
    // Chrome does not always say when a page got its title.
    let now = inst.refresh_targets().await.unwrap_or_default();
    for t in tabs.iter_mut() {
        if let Some(n) = now.iter().find(|n| n.target_id == t.target_id && n.url == t.url && !n.title.is_empty() && !is_new_tab_page(&n.url)) {
            t.title = n.title.clone();
        }
    }
    let out: Vec<Value> = tabs
        .iter()
        .map(|t| {
            json!({
                "tab_id": tab_id(&t.target_id),
                "url": pyfmt::py_trunc_chars(&t.url, 90),
                "title": pyfmt::py_trunc_chars(&t.title, 60),
            })
        })
        .collect();
    report_provenance(
        &state,
        "GET /tabs",
        tabs.into_iter().map(|t| t.url).collect(),
    );
    Ok(Response::ok(Value::Array(out)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_tab_pages() {
        assert!(is_new_tab_page("chrome://newtab"));
        assert!(is_new_tab_page("about:blank"));
        assert!(!is_new_tab_page("about:blank#x"));
        let o = TabOrder::default();
        o.push("b");
        o.push("a");
        o.push("b");
        assert_eq!(o.ids(), ["b", "a"]);
        o.remove("b");
        assert_eq!(o.ids(), ["a"]);
    }
}
