//! A page's own upload button opens the system's file dialog, where no agent
//! can go. While an agent acts, Chrome hands over the file field behind the
//! dialog instead of opening it, and `upload_file {path}` fills that field.
//! Between two calls the dialogs open as ever: the person may be clicking.

use crate::browser::cdp::{EventFilter, EventStream};
use crate::browser::session::{BrowserInstance, Page};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// A page that is busy takes the word when it is free again; the act itself is
/// what waits for it, and says so.
const A_MOMENT: Duration = Duration::from_millis(500);

const INTERCEPT: &str = "Page.setInterceptFileChooserDialog";

/// The file field a page wants filled.
#[derive(Debug, Clone, PartialEq)]
pub struct Asked {
    pub node: i64,
    pub session: String,
    pub frame: String,
}

/// File dialogs are handed over for as long as this lives.
pub struct Chooser {
    inst: Arc<BrowserInstance>,
    /// The page and the frames of other sites in it.
    sessions: Vec<String>,
    events: EventStream,
}

impl Chooser {
    pub async fn hold(inst: &Arc<BrowserInstance>, page: &Page) -> Chooser {
        let main = page.session_id().to_string();
        let mut sessions = vec![main];
        // A frame's own frames come after it.
        for _ in 0..4 {
            let inner: Vec<String> = inst
                .registry()
                .snapshot()
                .into_iter()
                .filter(|t| t.kind == "iframe" && t.parent_session_id.as_ref().is_some_and(|p| sessions.contains(p)))
                .filter_map(|t| t.session_id)
                .filter(|s| !sessions.contains(s))
                .collect();
            if inner.is_empty() {
                break;
            }
            sessions.extend(inner);
        }
        let chooser = Chooser { inst: inst.clone(), sessions, events: inst.cdp().subscribe(EventFilter::methods(["Page.fileChooserOpened"])) };
        chooser.set(true).await;
        chooser
    }

    async fn set(&self, enabled: bool) {
        let cdp = self.inst.cdp();
        futures_util::future::join_all(self.sessions.iter().map(|s| cdp.send_timeout(INTERCEPT, json!({"enabled": enabled}), Some(s), A_MOMENT))).await;
    }

    /// The last field asked for since the last time this was called.
    pub fn asked(&mut self) -> Option<Asked> {
        let mut last = None;
        while let Some(ev) = self.events.try_recv() {
            let Some(session) = ev.session_id.filter(|s| self.sessions.contains(s)) else { continue };
            // Without a field behind it, only a person could answer.
            if let Some(node) = ev.params.get("backendNodeId").and_then(Value::as_i64) {
                let frame = ev.params.get("frameId").and_then(Value::as_str).unwrap_or("").to_string();
                last = Some(Asked { node, session, frame });
            }
        }
        last
    }

    /// The dialogs are the person's again.
    pub async fn release(mut self) {
        self.set(false).await;
        self.sessions.clear();
    }
}

/// A call that was broken off leaves nothing behind either.
impl Drop for Chooser {
    fn drop(&mut self) {
        if tokio::runtime::Handle::try_current().is_ok() {
            for s in &self.sessions {
                self.inst.cdp().send_detached(INTERCEPT, json!({"enabled": false}), Some(s));
            }
        }
    }
}
