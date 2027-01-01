//! The browser's page as the pictures of a film: what the browser draws of the
//! tab the agent works in, with Meccha's own pointer, also where the browser
//! has no window or others cover it.

use super::super::watch::Opens;
use crate::browser::stream::{frames::decode_frame, screencast::SizeGate};
use crate::browser::{BrowserInstance, Event, EventFilter, EventStream};
use meccha_watch::stream::{Look, Views};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::runtime::Handle;

/// Between two pictures: as often as a film takes one.
const APART: Duration = Duration::from_millis(66);
const WAIT: Duration = Duration::from_millis(100);
/// How long the browser may take to begin with a tab.
const BEGINS: Duration = Duration::from_secs(5);

/// `tab` says each time which tab is meant: the film goes along to another.
/// None: it was closed.
pub(crate) fn opens(inst: Arc<BrowserInstance>, tab: impl Fn() -> Option<String> + Send + 'static) -> Opens {
    let rt = Handle::current();
    Box::new(move || Ok(Box::new(Shown { rt, inst, tab: Box::new(tab), on: None, next: Instant::now() }) as Box<dyn Views>))
}

struct Shown {
    rt: Handle,
    inst: Arc<BrowserInstance>,
    tab: Box<dyn Fn() -> Option<String> + Send>,
    on: Option<On>,
    next: Instant,
}

/// The live pictures of one tab, in a session of their own: what else looks at
/// the tab begins and ends its own.
struct On {
    tab: String,
    session: String,
    events: EventStream,
    gate: SizeGate,
}

impl Shown {
    fn begin(&self, tab: String) -> Result<On, String> {
        let cdp = self.inst.cdp();
        self.rt.block_on(async {
            let begins = async {
                let session = self.inst.attach_beside(&tab).await.map_err(|e| e.to_string())?.to_string();
                let events = cdp.subscribe(EventFilter::method("Page.screencastFrame").session(session.clone()));
                let how = json!({"format": "jpeg", "quality": 90, "everyNthFrame": 1});
                let begun = cdp.send("Page.startScreencast", how, Some(&session)).await;
                let on = On { tab, session, events, gate: SizeGate::new(None) };
                match begun {
                    Ok(_) => Ok(on),
                    Err(e) => {
                        self.end(on);
                        Err(e.to_string())
                    }
                }
            };
            tokio::time::timeout(BEGINS, begins).await.unwrap_or_else(|_| Err("the browser does not answer".into()))
        })
    }

    fn end(&self, on: On) {
        let _ = self.inst.cdp().hand("Target.detachFromTarget", json!({"sessionId": on.session}), None);
    }

    /// The newest picture that has come, if it is one of the whole page.
    fn newest(&self, on: &mut On) -> Option<String> {
        let mut event: Option<Event> = self.rt.block_on(async { tokio::time::timeout(WAIT, on.events.recv()).await }).ok().flatten();
        let mut newest = None;
        while let Some(e) = event {
            // Without this the browser sends no more.
            let _ = self.inst.cdp().hand("Page.screencastFrameAck", json!({"sessionId": e.params["sessionId"]}), Some(&on.session));
            // One of a part, taken meanwhile, shows up here in its size.
            if on.gate.admit(SizeGate::key(&e.params["metadata"]), Instant::now()) {
                newest = e.params.get("data").and_then(Value::as_str).map(str::to_string).or(newest);
            }
            event = on.events.try_recv();
        }
        newest
    }
}

impl Views for Shown {
    fn next(&mut self) -> Look {
        std::thread::sleep(self.next.saturating_duration_since(Instant::now()));
        self.next = Instant::now() + APART;
        if !self.inst.is_alive() {
            return Look::Gone("the browser was closed".into());
        }
        let unseen = |why: String| {
            std::thread::sleep(WAIT);
            Look::Unseen(Instant::now(), why)
        };
        let Some(tab) = (self.tab)() else { return Look::Gone("its tab was closed".into()) };
        let mut on = match self.on.take() {
            Some(on) if on.tab == tab => on,
            before => {
                if let Some(before) = before {
                    self.end(before);
                }
                match self.begin(tab) {
                    Ok(on) => on,
                    Err(why) => return unseen(format!("the page gives no pictures ({why})")),
                }
            }
        };
        let newest = self.newest(&mut on);
        self.on = Some(on);
        let now = Instant::now();
        match newest.and_then(|data| decode_frame(&data).ok()) {
            Some(image) => Look::New(now, image),
            None => Look::Same(now),
        }
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        if let Some(on) = self.on.take() {
            self.end(on);
        }
    }
}
