//! browser-use's `SecurityWatchdog` as Pyris runs it (spec Part F §3.7):
//! no `allowed_domains`, no `prohibited_domains`, no IP blocking. What is
//! left is the URL-shape rule (a URL needs a host unless it is one of the
//! new-tab pages, `about:blank`, `data:` or `blob:`) and its two reactions:
//! a finished navigation to such a URL is sent to `about:blank`, and an
//! engine-created tab with one is closed. Nothing else is restricted.
//!
//! TODO(merge): WP2's `actions::security` owns `is_url_allowed` (it gates
//! `navigate` before it starts); this is a local copy until WP2 lands, and
//! the two must stay identical.

use super::super::session::BrowserInstance;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// `_WHATWG_C0_CONTROL_OR_SPACE`.
fn is_c0_or_space(c: char) -> bool {
    c <= ' '
}

/// `urllib.parse.urlsplit`'s scheme and netloc (lowercased scheme).
/// `Err` is the `ValueError` urlsplit raises (bad IPv6 brackets).
pub fn urlsplit_scheme_netloc(url: &str) -> Result<(String, String), String> {
    let url: String = url
        .trim_start_matches(is_c0_or_space)
        .chars()
        .filter(|c| !matches!(c, '\t' | '\r' | '\n'))
        .collect();
    let mut scheme = String::new();
    let mut rest: &str = &url;
    if let Some(i) = url.find(':') {
        let first = url.chars().next().unwrap_or(' ');
        if i > 0
            && first.is_ascii_alphabetic()
            && url[..i]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        {
            scheme = url[..i].to_ascii_lowercase();
            rest = &url[i + 1..];
        }
    }
    let mut netloc = String::new();
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        netloc = after[..end].to_string();
        let (open, close) = (netloc.contains('['), netloc.contains(']'));
        if open != close {
            return Err("Invalid IPv6 URL".into());
        }
        if open && close {
            check_bracketed_netloc(&netloc)?;
        }
    }
    Ok((scheme, netloc))
}

/// `urllib.parse._check_bracketed_netloc`.
fn check_bracketed_netloc(netloc: &str) -> Result<(), String> {
    let host_port = netloc.rsplit_once('@').map_or(netloc, |(_, h)| h);
    if let Some((before, bracketed)) = host_port.split_once('[') {
        if !before.is_empty() {
            return Err("Invalid IPv6 URL".into());
        }
        let (host, port) = bracketed.split_once(']').unwrap_or((bracketed, ""));
        if !port.is_empty() && !port.starts_with(':') {
            return Err("Invalid IPv6 URL".into());
        }
        // `_check_bracketed_host`.
        if let Some(rest) = host.strip_prefix('v') {
            let ok = rest.split_once('.').is_some_and(|(hex, tail)| {
                !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit()) && !tail.is_empty()
            });
            if !ok {
                return Err("IPvFuture address is invalid".into());
            }
        } else {
            match host.parse::<std::net::IpAddr>() {
                Ok(std::net::IpAddr::V6(_)) => {}
                Ok(std::net::IpAddr::V4(_)) => {
                    return Err("An IPv4 address cannot be in brackets".into())
                }
                Err(_) => {
                    // ipaddress accepts a scope id (`fe80::1%eth0`).
                    let base = host.split_once('%').map_or(host, |(b, _)| b);
                    if base.parse::<std::net::Ipv6Addr>().is_err() || host.ends_with('%') {
                        return Err(format!(
                            "{host:?} does not appear to be an IPv4 or IPv6 address"
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

/// `urlparse(url).hostname`: lowercased, `None` when empty.
pub fn urlparse_hostname(netloc: &str) -> Option<String> {
    let hostinfo = netloc.rsplit_once('@').map_or(netloc, |(_, h)| h);
    let hostname = match hostinfo.split_once('[') {
        Some((_, bracketed)) => bracketed.split_once(']').map_or(bracketed, |(h, _)| h),
        None => hostinfo.split_once(':').map_or(hostinfo, |(h, _)| h),
    };
    if hostname.is_empty() {
        return None;
    }
    Some(match hostname.split_once('%') {
        Some((h, zone)) => format!("{}%{zone}", h.to_lowercase()),
        None => hostname.to_lowercase(),
    })
}

/// browser-use `SecurityWatchdog._is_url_allowed` with Pyris's profile
/// (no domain lists, `block_ip_addresses` off).
pub fn is_url_allowed(url: &str) -> bool {
    if matches!(
        url,
        "about:blank" | "chrome://new-tab-page/" | "chrome://new-tab-page" | "chrome://newtab/"
    ) {
        return true;
    }
    let Ok((scheme, netloc)) = urlsplit_scheme_netloc(url) else {
        return false;
    };
    if scheme == "data" || scheme == "blob" {
        return true;
    }
    urlparse_hostname(&netloc).is_some()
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

/// pyris engine: `SecurityWatchdog.on_NavigationCompleteEvent`.
pub async fn on_navigation_complete(instance: &Arc<BrowserInstance>, target_id: &str, url: &str) {
    if is_url_allowed(url) {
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

/// pyris engine: `SecurityWatchdog.on_TabCreatedEvent`.
pub async fn on_tab_created(instance: &Arc<BrowserInstance>, target_id: &str, url: &str) {
    if is_url_allowed(url) {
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
        assert_eq!(
            urlparse_hostname("u@WWW.A.com:80").as_deref(),
            Some("www.a.com")
        );
        assert_eq!(
            urlparse_hostname("[FE80::1%Eth0]:1").as_deref(),
            Some("fe80::1%Eth0")
        );
    }
}
