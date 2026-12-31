//! What the extension asks for: whether the person is in the window, and new
//! tabs for links, opened behind the person's windows. `links.js` keeps
//! Chrome from opening those in front. (A tab the extension opens itself
//! comes to its site as a stranger, without the login.)

use super::super::cdp::EventFilter;
use super::super::session::BrowserInstance;
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) const NAME: &str = "mecchaAsks";

/// Answer it for as long as the browser runs.
pub(crate) fn follow(inst: &Arc<BrowserInstance>) {
    let mut events = inst.cdp().subscribe(EventFilter::methods(["Runtime.bindingCalled", "Target.targetCreated"]));
    let weak = Arc::downgrade(inst);
    tokio::spawn(async move {
        while let Some(ev) = events.recv().await {
            let Some(inst) = weak.upgrade() else { break };
            let Some(beside) = &inst.beside else { break };
            if ev.method == "Target.targetCreated" {
                // A window a page opens comes over the others on Windows.
                let info = &ev.params["targetInfo"];
                if info["type"] == "page" && info["openerId"].is_string() && beside.front().is_null() {
                    super::behind(inst.pid());
                }
                continue;
            }
            if ev.params["name"] != NAME {
                continue;
            }
            let asked: Value = ev.params["payload"].as_str().and_then(|p| serde_json::from_str(p).ok()).unwrap_or_default();
            if let Some(n) = asked["front"].as_u64() {
                let told = json!({"expression": format!("told({n}, {})", beside.front())});
                inst.cdp().send_detached("Runtime.evaluate", told, ev.session_id.as_deref());
            } else if asked["opens"].is_string() {
                let opening = beside.opening.clone().lock_owned().await;
                tokio::spawn(async move {
                    if let Err(e) = opens(&inst, &asked).await {
                        log::warn!("browser: a link to a new tab did not open: {e}");
                    }
                    drop(opening);
                });
            }
        }
    });
}

async fn opens(inst: &Arc<BrowserInstance>, asked: &Value) -> Result<(), String> {
    // A click of the person's own in the tab before them is as ever.
    if asked["theirs"] == true {
        let mut tab = json!({"url": asked["opens"]});
        if let Some(place) = asked["source"].as_str().and_then(|from| inst.place_of(from)) {
            tab["browserContextId"] = json!(place);
        }
        return inst.cdp().send("Target.createTarget", tab, None).await.map(drop).map_err(|e| e.to_string());
    }
    // With the logins of the tab it comes from.
    let from = asked["source"].as_str();
    let page = inst.new_page_in(from.and_then(|from| inst.place_of(from)).as_deref(), None).await.map_err(|e| e.to_string())?;
    if let Some(from) = from {
        inst.registry().led_from(page.target_id(), from);
    }
    let go = json!({"url": asked["opens"], "referrer": asked["from"], "referrerPolicy": policy(&asked["policy"]), "transitionType": "link"});
    // Whoever looks at the tab waits for the page.
    tokio::spawn(async move {
        let went = page.send("Page.navigate", go).await;
        // A file and no page: nothing is left of the tab, as ever.
        if went.is_ok_and(|w| w["isDownload"] == true) {
            let _ = page.close().await;
        }
    });
    Ok(())
}

/// The protocol's word for what a page lets be told of where a visitor comes
/// from: `no-referrer` is `noReferrer` there.
fn policy(said: &Value) -> String {
    const ALL: [&str; 8] =
        ["no-referrer", "no-referrer-when-downgrade", "origin", "origin-when-cross-origin", "same-origin", "strict-origin", "strict-origin-when-cross-origin", "unsafe-url"];
    let said = said.as_str().unwrap_or_default().trim().to_ascii_lowercase();
    let known = ALL.into_iter().find(|p| *p == said).unwrap_or("strict-origin-when-cross-origin");
    let mut words = known.split('-');
    let first = words.next().unwrap_or_default().to_string();
    words.fold(first, |out, w| out + &w[..1].to_ascii_uppercase() + &w[1..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_says_what_is_told_of_it() {
        assert_eq!(policy(&json!("no-referrer")), "noReferrer");
        assert_eq!(policy(&json!(" Same-Origin")), "sameOrigin");
        assert_eq!(policy(&json!("unsafe-url")), "unsafeUrl");
        assert_eq!(policy(&json!("")), "strictOriginWhenCrossOrigin");
        assert_eq!(policy(&Value::Null), "strictOriginWhenCrossOrigin");
    }
}
