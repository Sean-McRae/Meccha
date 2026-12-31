//! `search`, `navigate`, `go_back` and the handlers they
//! dispatch: `BrowserSession.on_NavigateToUrlEvent` / `_navigate_and_wait`
//! (+ the SecurityWatchdog's navigate/complete handlers) and
//! `DefaultActionWatchdog.on_GoBackEvent`.

use super::{bu_action, spec};
use crate::actions::common::{
    error_result, focused_session, is_new_tab_page, memory_result, page_targets, switch_tab,
    with_event_timeout, BuError, BuResult,
};
use crate::actions::hooks::StateSummary;
use crate::actions::registry::py_strip;
use crate::dom::selector_map::get_browser_state_summary;
use crate::dom::serialize::EMPTY_DOM_TEXT;
use crate::actions::model::{Field, ParamModel, Ty};
use crate::actions::security;
use crate::error::BrowserError;
use crate::net;
use crate::session::{NavigateOptions, WaitUntil};
use crate::traits::{ActionCtx, ActionResult, ParamKind, ParamSpec};
use serde_json::{json, Map, Value};
use std::time::{Duration, Instant};

/// Open item 4 (settled from source): cdp-use keeps one callback per CDP
/// method for the whole connection. SessionManager registers its global
/// `Page.lifecycleEvent` handler at connect; with HAR recording on (the contract's
/// default `S['har']`) HarRecordingWatchdog registers its own on
/// `BrowserConnectedEvent`, which replaces it. `_navigate_and_wait` then
/// never sees a lifecycle event and every cross-document navigation waits
/// its whole readiness budget (3 s same host, 8 s otherwise) before it
/// returns (the timeout status goes only into `NavigationCompleteEvent.
/// loading_status`, which nothing reads). the net package reproduces the same rule for
/// `Network.responseReceived`; this reproduces it for navigation. `false`
/// waits for `load` instead.
///
/// Off in Meccha: the shadowing is a handler-registration accident in the
/// library, not a capability, and it made every navigation 3-8 s slower
/// with HAR on. HAR is still recorded; navigation returns at `load`.
pub const REPRODUCE_HAR_LIFECYCLE_SHADOWING: bool = false;

/// Whether this session's HAR watchdog has shadowed the lifecycle handler.
fn har_shadows_lifecycle(ctx: &ActionCtx) -> bool {
    REPRODUCE_HAR_LIFECYCLE_SHADOWING
        && net::session_net(&ctx.state).is_some_and(|n| n.har().is_some_and(|h| h.is_enabled()))
}

const SEARCH_PARAMS: &[ParamSpec] = &[
    spec("query", ParamKind::Str, false, None, ""),
    spec(
        "engine",
        ParamKind::Str,
        false,
        Some("\"duckduckgo\""),
        "duckduckgo, google, bing (use duckduckgo by default because less captchas)",
    ),
];
const NAVIGATE_PARAMS: &[ParamSpec] = &[
    spec("url", ParamKind::Str, false, None, ""),
    spec("new_tab", ParamKind::Bool, false, Some("false"), ""),
];
const NO_PARAMS: &[ParamSpec] = &[spec(
    "description",
    ParamKind::Str,
    true,
    None,
    "Optional description for the action",
)];

/// browser-use: SearchAction
pub fn search_model() -> ParamModel {
    ParamModel::type1(
        "SearchAction",
        vec![
            Field::required("query", Ty::Str),
            Field::with_default("engine", Ty::Str, json!("duckduckgo")).desc(SEARCH_PARAMS[1].description),
        ],
    )
}

/// browser-use: NavigateAction
pub fn navigate_model() -> ParamModel {
    ParamModel::type1(
        "NavigateAction",
        vec![
            Field::required("url", Ty::Str),
            Field::with_default("new_tab", Ty::Bool, json!(false)),
        ],
    )
}

/// browser-use: NoParamsAction (`extra='ignore'`)
pub fn no_params_model() -> ParamModel {
    ParamModel::type1(
        "NoParamsAction",
        vec![Field::with_default("description", Ty::Str, Value::Null)
            .nullable()
            .desc("Optional description for the action")],
    )
}

bu_action!(Search, "search", "", SEARCH_PARAMS, true, search);
bu_action!(Navigate, "navigate", "", NAVIGATE_PARAMS, true, navigate);
bu_action!(GoBack, "go_back", "Go back", NO_PARAMS, true, go_back);

/// Python `urllib.parse.quote_plus`.
pub fn quote_plus(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Python `str.title()`.
pub fn py_title(s: &str) -> String {
    let mut out = String::new();
    let mut prev_cased = false;
    for c in s.chars() {
        if c.is_alphabetic() {
            if prev_cased {
                out.extend(c.to_lowercase());
            } else {
                out.extend(c.to_uppercase());
            }
            prev_cased = true;
        } else {
            out.push(c);
            prev_cased = false;
        }
    }
    out
}

/// browser-use: Tools.search
async fn search(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let query = p["query"].as_str().unwrap_or_default().to_string();
    let engine = p["engine"].as_str().unwrap_or_default().to_string();
    let q = quote_plus(&query);
    let url = match engine.to_lowercase().as_str() {
        "duckduckgo" => format!("https://duckduckgo.com/?q={q}"),
        "google" => format!("https://www.google.com/search?q={q}&udm=14"),
        "bing" => format!("https://www.bing.com/search?q={q}"),
        _ => {
            return Ok(error_result(format!(
                "Unsupported search engine: {engine}. Options: duckduckgo, google, bing"
            )))
        }
    };
    match navigate_to_url_event(ctx, &url, false).await {
        Ok(()) => {
            let memory = format!("Searched {} for '{query}'", py_title(&engine));
            Ok(memory_result(memory.clone(), memory))
        }
        Err(e) => Ok(error_result(format!(
            "Failed to search {engine} for \"{query}\": {}",
            e.message()
        ))),
    }
}

/// `NavigateToUrlEvent(url, new_tab)` dispatched and awaited with
/// `event_result(raise_if_any=True)`: the session handler, then the
/// SecurityWatchdog's, under the event's 30 s timeout.
pub async fn navigate_to_url_event(ctx: &ActionCtx, url: &str, new_tab: bool) -> BuResult<()> {
    // Said before the page goes anywhere, and in its own words.
    if net::files::is_file(url) && !net::files::may_open(&ctx.state, url) {
        return Err(BuError::value(security::FILE_BLOCKED));
    }
    let session = with_event_timeout(
        "NavigateToUrlEvent",
        "BrowserSession.on_NavigateToUrlEvent",
        30.0,
        on_navigate_to_url(ctx, url, new_tab),
    )
    .await;
    // browser-use: SecurityWatchdog.on_NavigateToUrlEvent (runs after the session
    // handler; the first handler error wins in event_result).
    let security = if net::security::may_visit(&ctx.state, url) {
        Ok(())
    } else {
        Err(BuError::value(security::navigation_blocked_message(url)))
    };
    session.and(security)
}

/// browser-use: BrowserSession.on_NavigateToUrlEvent
async fn on_navigate_to_url(ctx: &ActionCtx, url: &str, new_tab: bool) -> BuResult<()> {
    let Some(current) = ctx.instance.focused_target() else {
        // 'Cannot navigate - browser not connected' (logged, no error).
        return Ok(());
    };
    let current_url = ctx.instance.registry().get(&current).map(|t| t.url).unwrap_or_default();
    let new_tab = new_tab && !is_new_tab_page(&current_url);
    let target_id = if new_tab {
        let blank = page_targets(ctx)
            .into_iter()
            .find(|t| t.url == "about:blank" && t.target_id != current)
            .map(|t| t.target_id);
        match blank {
            Some(t) => t,
            None => match ctx.instance.new_page(None).await {
                Ok(p) => {
                    let id = p.target_id().to_string();
                    // `await self.event_bus.dispatch(TabCreatedEvent(...))`.
                    net::on_tab_created(&ctx.state, &id, "about:blank").await;
                    id
                }
                Err(_) => current.clone(),
            },
        }
    } else {
        current.clone()
    };
    if ctx.instance.focused_target().as_deref() != Some(target_id.as_str()) {
        if let Err(e) = switch_tab(ctx, Some(&target_id)).await {
            navigation_complete(ctx, &target_id, url).await;
            return Err(e);
        }
    }
    let result = navigate_and_wait(ctx, url, &target_id).await;
    // `await self.event_bus.dispatch(NavigationCompleteEvent(target_id,
    // url=event.url, ...))`, on success and on failure alike: the
    // DownloadsWatchdog PDF check, then SecurityWatchdog's about:blank bounce.
    navigation_complete(ctx, &target_id, url).await;
    result
}

/// browser-use `NavigationCompleteEvent` handlers (the net package's watchdogs). A
/// session the net package has not started still gets the security bounce.
async fn navigation_complete(ctx: &ActionCtx, target_id: &str, url: &str) {
    if net::session_net(&ctx.state).is_some() {
        net::on_navigation_complete(&ctx.state, target_id, url).await;
    } else {
        net::security::on_navigation_complete(&ctx.state, &ctx.instance, target_id, url).await;
    }
}

/// browser-use: BrowserSession._navigate_and_wait (wait_until='load',
/// nav_timeout = the event's 30 s).
async fn navigate_and_wait(ctx: &ActionCtx, url: &str, target_id: &str) -> BuResult<()> {
    let page = ctx.instance.page(target_id).await?;
    let start = Instant::now();
    let current_url = page.info().map(|t| t.url).unwrap_or_default();
    let host = |u: &str| u.split('/').nth(2).map(str::to_string);
    let same_domain = url.starts_with("http") && current_url.starts_with("http") && host(url) == host(&current_url);
    let timeout = if same_domain { 3.0 } else { 8.0 };
    let nav_timeout = 30.0;
    let shadowed = har_shadows_lifecycle(ctx);
    let r = page
        .navigate_with(
            url,
            NavigateOptions {
                // Shadowed: only the `Page.navigate` reply counts, then the
                // whole budget passes unobserved (see above).
                wait_until: if shadowed { WaitUntil::Commit } else { WaitUntil::Load },
                timeout: Some(Duration::from_secs_f64(timeout)),
                nav_timeout: Some(Duration::from_secs_f64(nav_timeout)),
                referrer: None,
            },
        )
        .await;
    match r {
        Ok(nav) => {
            // Same-document navigations (no loaderId) return at once.
            if shadowed && nav.loader_id.is_some() {
                tokio::time::sleep(Duration::from_secs_f64(timeout)).await;
            }
            Ok(())
        }
        Err(BrowserError::Navigation { reason, .. }) => {
            Err(BuError::runtime(format!("Navigation failed: {reason}")))
        }
        Err(e) if e.is_timeout() => Err(BuError::runtime(format!(
            "Page.navigate() timed out after {}s ({:.0}ms) for {url}",
            crate::pyfmt::py_float_str(nav_timeout),
            start.elapsed().as_secs_f64() * 1000.0
        ))),
        Err(e) => Err(e.into()),
    }
}

/// browser-use `get_browser_state_summary(include_screenshot=False)` as the
/// health check reads it (the dom package's DOM build, which also refreshes the cached
/// selector map as browser-use's call does).
async fn state_summary(ctx: &ActionCtx) -> BuResult<StateSummary> {
    let st = get_browser_state_summary(&ctx.state, &ctx.instance)
        .await
        .map_err(BuError::exception)?;
    Ok(StateSummary {
        // `llm_representation()` is this text exactly when `_root is None`.
        root_is_none: st.text == EMPTY_DOM_TEXT,
        llm_representation_empty: py_strip(&st.text).is_empty(),
        url: st.url,
    })
}

/// Whether the document shows something: text, a picture or a control.
async fn has_content(ctx: &ActionCtx) -> bool {
    const JS: &str = "(() => { const b = document.body; return !!b && ((b.innerText || '').trim().length > 0 || \
        !!b.querySelector('img,canvas,video,svg,iframe,input,button,embed,object')); })()";
    let Ok((page, _)) = focused_session(ctx).await else { return false };
    page.evaluate(JS).await.is_ok_and(|v| v == true)
}

fn is_http(url: &str) -> bool {
    let l = url.to_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

/// browser-use: Tools.navigate
async fn navigate(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let url = p["url"].as_str().unwrap_or_default().to_string();
    let new_tab = p["new_tab"].as_bool().unwrap_or(false);
    let body = async {
        navigate_to_url_event(ctx, &url, new_tab).await?;
        if !new_tab {
            let empty = |s: &StateSummary| s.root_is_none || s.llm_representation_empty;
            // A page with anything on it needs no capture to say so.
            let state = match has_content(ctx).await {
                true => None,
                false => Some(state_summary(ctx).await?).filter(|s| is_http(&s.url) && empty(s)),
            };
            if state.is_some() {
                tokio::time::sleep(Duration::from_secs(3)).await;
                let state = state_summary(ctx).await?;
                if is_http(&state.url) && empty(&state) {
                    let _ = navigate_to_url_event(ctx, &url, false).await;
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    let state = state_summary(ctx).await?;
                    if is_http(&state.url) && state.root_is_none {
                        return Ok(error_result(format!(
                            "Page loaded but returned empty content for {url}. The page may require JavaScript that failed to render, use anti-bot measures, or have a connection issue (e.g. tunnel/proxy error). Try a different URL or approach."
                        )));
                    }
                }
            }
        }
        Ok(if new_tab {
            memory_result(
                format!("\u{1f517}  Opened new tab with url {url}"),
                format!("Opened new tab with URL {url}"),
            )
        } else {
            let memory = format!("Navigated to {url}");
            memory_result(format!("\u{1f517} {memory}"), memory)
        })
    };
    let r: BuResult<ActionResult> = body.await;
    match r {
        Ok(r) => Ok(r),
        Err(e) => {
            let msg = e.message().to_string();
            let is_runtime = matches!(&e, BuError::Py { type_name, .. } if type_name == "RuntimeError");
            if is_runtime && msg.contains("CDP client not initialized") {
                return Ok(error_result(format!("Browser connection error: {msg}")));
            }
            let net = [
                "ERR_NAME_NOT_RESOLVED",
                "ERR_INTERNET_DISCONNECTED",
                "ERR_CONNECTION_REFUSED",
                "ERR_TIMED_OUT",
                "ERR_TUNNEL_CONNECTION_FAILED",
                "net::",
            ];
            if net.iter().any(|n| msg.contains(n)) {
                return Ok(error_result(format!("Navigation failed - site unavailable: {url}")));
            }
            Ok(error_result(format!("Navigation failed: {msg}")))
        }
    }
}

/// browser-use: DefaultActionWatchdog.on_GoBackEvent
async fn on_go_back(ctx: &ActionCtx) -> BuResult<()> {
    let (_, s) = focused_session(ctx).await?;
    let history = s.send("Page.getNavigationHistory", Value::Null).await?;
    let current = history.get("currentIndex").and_then(Value::as_i64).unwrap_or(0);
    let entries = history.get("entries").and_then(Value::as_array).cloned().unwrap_or_default();
    if current <= 0 {
        // 'Cannot go back - no previous entry in history' (logged).
        return Ok(());
    }
    let Some(prev) = entries.get(current as usize - 1) else {
        return Ok(());
    };
    s.send("Page.navigateToHistoryEntry", json!({"entryId": prev.get("id").cloned().unwrap_or(Value::Null)}))
        .await?;
    // Until it has left: what the page then needs is waited for as after
    // every action.
    let until = tokio::time::Instant::now() + Duration::from_millis(500);
    while tokio::time::Instant::now() < until {
        let now = s.send("Page.getNavigationHistory", Value::Null).await;
        if now.is_err() || now.is_ok_and(|h| h.get("currentIndex").and_then(Value::as_i64) != Some(current)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Ok(())
}

/// browser-use: Tools.go_back — `await event` only, so handler errors do not
/// reach the action.
async fn go_back(ctx: &ActionCtx, _p: Map<String, Value>) -> BuResult<ActionResult> {
    let _ = with_event_timeout("GoBackEvent", "DefaultActionWatchdog.on_GoBackEvent", 15.0, on_go_back(ctx)).await;
    Ok(ActionResult::content("Navigated back"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_string_helpers() {
        assert_eq!(quote_plus("a b/c?d=é"), "a+b%2Fc%3Fd%3D%C3%A9");
        assert_eq!(py_title("duckduckgo"), "Duckduckgo");
        assert_eq!(py_title("DuckDuckGo"), "Duckduckgo");
        assert_eq!(py_title("bing2go x"), "Bing2Go X");
    }
}
