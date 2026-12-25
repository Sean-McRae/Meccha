//! browser-use's `AboutBlankWatchdog`: a new `about:blank` tab when the last
//! tab closes (so the browser never exits for want of a window). What an
//! empty tab shows is Meccha's own ([`super::start`]).

use super::super::net::SessionNet;
use super::super::session::BrowserInstance;
use serde_json::{json, Value};
use std::sync::Arc;

/// browser-use `_cdp_get_all_pages()` (tabs whose URL is http(s), a new-tab
/// page or exactly `about:blank`).
pub fn valid_pages(instance: &BrowserInstance) -> Vec<super::super::session::TargetInfo> {
    instance
        .targets()
        .into_iter()
        .filter(|t| matches!(t.kind.as_str(), "page" | "tab"))
        .filter(|t| {
            let u = t.url.as_str();
            super::tabs::is_new_tab_page(u)
                || u == "about:blank"
                || u.starts_with("http://")
                || u.starts_with("https://")
                || u.starts_with("file://")
        })
        .collect()
}

/// browser-use: `AboutBlankWatchdog.on_TabClosedEvent`: with no tab left,
/// open an `about:blank` one (browser-use `NavigateToUrlEvent(new_tab=True)`:
/// a new focused tab, its `TabCreatedEvent`).
pub async fn on_tab_closed(
    state: &Arc<super::super::daemon_state::DaemonState>,
    net: &Arc<SessionNet>,
) {
    if net.is_stopping() {
        return;
    }
    let Some(instance) = net.instance() else {
        return;
    };
    if !instance.is_alive() || instance.cdp().is_closed() {
        return;
    }
    if !valid_pages(&instance).is_empty() {
        return;
    }
    let created = instance
        .cdp()
        .send("Target.createTarget", json!({"url": "about:blank"}), None)
        .await;
    let target_id = match created {
        Ok(r) => r
            .get("targetId")
            .and_then(Value::as_str)
            .map(str::to_string),
        Err(e) => {
            log::error!("browser: Error ensuring about:blank tab: {e}");
            None
        }
    };
    if let Some(id) = target_id {
        if let Ok(page) = instance.page(&id).await {
            instance.set_focus(page.target_id());
        }
        super::super::net::on_tab_created(state, &id, "about:blank").await;
    }
}
