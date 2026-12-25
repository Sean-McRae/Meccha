//! browser-use's `SecurityWatchdog` as the contract runs it:
//! no `allowed_domains`, no `prohibited_domains`, no IP blocking. What is
//! left is the URL-shape rule (a URL needs a host unless it is one of the
//! new-tab pages, `about:blank`, `data:` or `blob:`) and its two reactions:
//! a finished navigation to such a URL is sent to `about:blank`, and an
//! engine-created tab with one is closed. Local files are the exception:
//! those that may be opened are ([`files`]). Nothing else is restricted.
//!
//! The URL rule itself is the actions package's [`actions::security::is_url_allowed`]
//! (it also gates `navigate` before it starts): one implementation.
//!
//! [`actions::security::is_url_allowed`]: crate::actions::security::is_url_allowed

use super::super::daemon_state::DaemonState;
use super::super::session::BrowserInstance;
use super::files;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

pub use crate::actions::security::is_url_allowed;

/// [`is_url_allowed`], and of the local files those that may be opened.
pub fn may_visit(state: &DaemonState, url: &str) -> bool {
    if files::is_file(url) { files::may_open(state, url) } else { is_url_allowed(url) }
}

/// browser-use `get_or_create_cdp_session(target_id)` (focus=True): the
/// target's session, focusing it when it is a tab.
async fn session_focused(instance: &Arc<BrowserInstance>, target_id: &str) -> Option<String> {
    let info = instance.registry().get(target_id)?;
    let session = info.session_id.clone()?;
    if info.is_page() && instance.focused_target().as_deref() != Some(target_id) {
        instance.set_focus(target_id);
    }
    let _ = instance
        .cdp()
        .send_timeout(
            "Runtime.runIfWaitingForDebugger",
            Value::Null,
            Some(&session),
            Duration::from_secs(3),
        )
        .await;
    Some(session)
}

/// browser-use: `SecurityWatchdog.on_NavigationCompleteEvent`.
pub async fn on_navigation_complete(state: &DaemonState, instance: &Arc<BrowserInstance>, target_id: &str, url: &str) {
    if may_visit(state, url) {
        return;
    }
    log::warn!("browser: Navigation to non-allowed URL detected: {url}");
    let Some(session) = session_focused(instance, target_id).await else {
        log::error!("browser: Failed to navigate to about:blank: no session for {target_id}");
        return;
    };
    if let Err(e) = instance
        .cdp()
        .send(
            "Page.navigate",
            json!({"url": "about:blank"}),
            Some(&session),
        )
        .await
    {
        log::error!("browser: Failed to navigate to about:blank: {e}");
    }
}

/// browser-use: `SecurityWatchdog.on_TabCreatedEvent`.
pub async fn on_tab_created(state: &DaemonState, instance: &Arc<BrowserInstance>, target_id: &str, url: &str) {
    if may_visit(state, url) {
        return;
    }
    log::warn!("browser: New tab created with disallowed URL: {url}");
    if let Err(e) = instance
        .cdp()
        .send("Target.closeTarget", json!({"targetId": target_id}), None)
        .await
    {
        log::error!("browser: Failed to close new tab with non-allowed URL: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostless_urls_are_the_only_ones_refused() {
        for ok in [
            "about:blank",
            "chrome://newtab/",
            "chrome://new-tab-page",
            "https://example.com/x",
            "http://127.0.0.1:8080/",
            "HTTP://[::1]:80/",
            "chrome://settings",
            "data:text/html,hi",
            "blob:https://a/1",
            "ftp://user:pw@Host/",
            "  https://a/",
            "chrome-error://chromewebdata/",
            "chrome://newtab",
        ] {
            assert!(is_url_allowed(ok), "{ok}");
        }
        for bad in [
            "about:blank#x",
            "about:srcdoc",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "http://:80/",
            "http://[::1/",
            "http://[1.2.3.4]/",
            "",
        ] {
            assert!(!is_url_allowed(bad), "{bad}");
        }
    }
}
