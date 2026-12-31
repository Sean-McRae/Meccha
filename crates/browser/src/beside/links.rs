//! Links to a new tab, opened behind the person's windows: `links.js` keeps
//! Chrome from it, the extension's worker says it here. (A tab the extension
//! opens itself comes to its site as a stranger, without the login.)

use super::super::cdp::EventFilter;
use super::super::session::BrowserInstance;
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) const NAME: &str = "mecchaOpens";

/// Open what is handed over, for as long as the browser runs.
pub(crate) fn follow(inst: &Arc<BrowserInstance>) {
    let mut events = inst.cdp().subscribe(EventFilter::methods(["Runtime.bindingCalled"]));
    let weak = Arc::downgrade(inst);
    tokio::spawn(async move {
        while let Some(ev) = events.recv().await {
            let Some(inst) = weak.upgrade() else { break };
            if ev.params["name"] != NAME {
                continue;
            }
            let asked: Value = ev.params["payload"].as_str().and_then(|p| serde_json::from_str(p).ok()).unwrap_or_default();
            let Some(url) = asked["url"].as_str() else { continue };
            let _opening = match &inst.beside {
                Some(beside) => Some(beside.opening.lock().await),
                None => None,
            };
            // A click of the person's own in the tab before them is as ever.
            let opened = if asked["theirs"] == true {
                inst.cdp().send("Target.createTarget", json!({"url": url}), None).await.map(drop).map_err(|e| e.to_string())
            } else {
                inst.new_page_in(None, Some(url)).await.map(drop).map_err(|e| e.to_string())
            };
            if let Err(e) = opened {
                log::warn!("browser: a link to a new tab did not open: {e}");
            }
        }
    });
}
