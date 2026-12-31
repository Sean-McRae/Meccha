//! Whether the page took a press. Chrome answers a click that fell between
//! two drawings of the same button like any other, and nothing happened: so
//! the page is listened to while it is pressed, and what it did not take is
//! not called done.

use super::super::cdp::CdpClient;
use super::super::session::BrowserInstance;
use super::targeting::send;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

const HEARD_JS: &str = include_str!("heard.js");
/// A page that is busy gets this long to say what it got.
const PATIENCE: Duration = Duration::from_secs(3);

/// Said behind a press of which the page has said nothing yet.
pub const UNANSWERED: &str = ". The page is busy and has not answered since: whether it took that is not known yet";

/// How every message begins that a press was not taken.
pub const NOT_TAKEN: &str = "the page did not take it: ";

/// Listens from here on until it is asked ([`Heard::taken`]).
pub struct Heard {
    cdp: CdpClient,
    session: String,
    object: String,
    /// One element is meant, so its page has to hear something.
    one: bool,
}

impl Heard {
    /// For a press on the element `object` is the handle of.
    pub async fn on(cdp: &CdpClient, sid: &str, object: &str) -> Option<Heard> {
        let ask = json!({"functionDeclaration": HEARD_JS, "objectId": object});
        Self::with(cdp, sid, "Runtime.callFunctionOn", ask, true).await
    }

    /// For a press at a point of the page.
    pub async fn page(cdp: &CdpClient, inst: &Arc<BrowserInstance>, sid: &str) -> Option<Heard> {
        let frame = inst.registry().by_session(sid)?.target_id;
        let world = json!({"frameId": frame, "worldName": "meccha-ear"});
        let world = send(cdp, "Page.createIsolatedWorld", world, Some(sid)).await.ok()?.get("executionContextId")?.as_i64()?;
        Self::with(cdp, sid, "Runtime.evaluate", json!({"expression": format!("{HEARD_JS}.call(null)"), "contextId": world}), false).await
    }

    async fn with(cdp: &CdpClient, sid: &str, method: &str, ask: Value, one: bool) -> Option<Heard> {
        // One that cannot be listened to is pressed all the same.
        let r = tokio::time::timeout(PATIENCE, send(cdp, method, ask, Some(sid))).await.ok()?.ok()?;
        let object = r.pointer("/result/objectId")?.as_str()?.to_string();
        Some(Heard { cdp: cdp.clone(), session: sid.to_string(), object, one })
    }

    /// After the press: `Err` says why it counts for nothing, `Ok(false)`
    /// that the page has not answered yet. `answered`: whether it did to the
    /// press itself, so that it has been heard by now if it came.
    pub async fn taken(self, answered: bool) -> Result<bool, String> {
        let ask = json!({"functionDeclaration": "function () { return this.end(); }", "objectId": self.object, "returnByValue": true});
        let said = match tokio::time::timeout(PATIENCE, send(&self.cdp, "Runtime.callFunctionOn", ask, Some(&self.session))).await {
            Err(_) => return Ok(false),
            // The page went on to another: it plainly took it.
            Ok(Err(_)) => return Ok(true),
            Ok(Ok(v)) => v.pointer("/result/value").cloned().unwrap_or(Value::Null),
        };
        let _ = self.cdp.begin("Runtime.releaseObject", json!({"objectId": self.object}), Some(&self.session));
        match (said[0].as_u64(), said[1] == true, said[2].as_str().unwrap_or("")) {
            (Some(0), ..) if !answered => Ok(false),
            (Some(0), ..) if self.one => Err(format!("{NOT_TAKEN}the press did not arrive there. Look at the page before you press again")),
            (_, _, other) if !other.is_empty() => Err(format!("{NOT_TAKEN}the page drew itself anew just then, and the press went to \"{other}\". Look what that did before you go on")),
            (_, true, _) => Err(format!("{NOT_TAKEN}it drew the same thing anew between press and release, so it got no whole click. Look whether anything happened; if not, press again")),
            _ => Ok(true),
        }
    }
}
