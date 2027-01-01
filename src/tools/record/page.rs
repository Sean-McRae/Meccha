//! The browser's page as the pictures of a film: what the browser draws of the
//! tab the agent works in, with Meccha's own pointer, also where the browser
//! has no window or others cover it. Over it stands its address: what was done
//! by going there would else have no cause to be seen.

use super::super::watch::Opens;
use crate::browser::stream::{frames::decode_frame, screencast::SizeGate};
use crate::browser::{BrowserInstance, Event, EventFilter, EventStream};
use image::RgbImage;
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

/// How high the address is that stands over a picture of this width.
pub(crate) fn bar(width: f32) -> f32 {
    width / 30.0
}

/// An address as it may be seen: without a name and password in it, and with
/// keys made unreadable as everywhere else.
fn plain(url: &str) -> String {
    if url == "about:blank" {
        return String::new();
    }
    let Some((kind, rest)) = url.split_once("://") else { return crate::security::redacted(url.to_string()) };
    let (place, more) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    crate::security::redacted(format!("{kind}://{}{more}", place.rsplit('@').next().unwrap_or(place)))
}

/// The page under its address.
struct Framed {
    page: Option<RgbImage>,
    url: String,
    over: RgbImage,
}

impl Framed {
    /// The picture, if the page or its address is another now.
    fn next(&mut self, page: Option<RgbImage>, url: String) -> Option<RgbImage> {
        let (new, went) = (page.is_some(), url != self.url);
        self.page = page.or(self.page.take());
        let page = self.page.as_ref().filter(|_| new || went)?;
        let (w, h) = page.dimensions();
        if went || self.over.width() != w {
            let high = (bar(w as f32).round() as u32).max(1);
            let drawn = meccha_pixels::mark::address(&plain(&url), w, high).or_else(|_| meccha_pixels::mark::address("", w, high));
            (self.url, self.over) = (url, drawn.ok()?);
        }
        RgbImage::from_raw(w, self.over.height() + h, [self.over.as_raw().as_slice(), page.as_raw()].concat())
    }
}

/// `tab` says each time which tab is meant: the film goes along to another.
/// None: it was closed.
pub(crate) fn opens(inst: Arc<BrowserInstance>, tab: impl Fn() -> Option<String> + Send + 'static) -> Opens {
    let rt = Handle::current();
    Box::new(move || Ok(Box::new(Shown { rt, inst, tab: Box::new(tab), on: None, framed: Framed { page: None, url: String::new(), over: RgbImage::new(0, 0) }, next: Instant::now() }) as Box<dyn Views>))
}

struct Shown {
    rt: Handle,
    inst: Arc<BrowserInstance>,
    tab: Box<dyn Fn() -> Option<String> + Send>,
    on: Option<On>,
    framed: Framed,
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
                self.framed.page = None;
                match self.begin(tab) {
                    Ok(on) => on,
                    Err(why) => return unseen(format!("the page gives no pictures ({why})")),
                }
            }
        };
        let newest = self.newest(&mut on);
        let url = self.inst.registry().get(&on.tab).map(|t| t.url).unwrap_or_default();
        self.on = Some(on);
        let now = Instant::now();
        match self.framed.next(newest.and_then(|data| decode_frame(&data).ok()), url) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_stands_over_the_page_and_a_new_one_is_a_new_picture() {
        let red = || RgbImage::from_pixel(600, 300, image::Rgb([200, 0, 0]));
        let mut framed = Framed { page: None, url: String::new(), over: RgbImage::new(0, 0) };
        assert!(framed.next(None, "http://a.example/".into()).is_none(), "no page yet");
        let first = framed.next(Some(red()), "http://a.example/".into()).unwrap();
        assert_eq!((first.dimensions(), first.get_pixel(300, 20).0, first.get_pixel(0, 0).0), ((600, 320), [200, 0, 0], [24, 24, 28]));
        assert!(framed.next(None, "http://a.example/".into()).is_none(), "nothing is new");
        // The page looks the same, and how it was reached is seen.
        let second = framed.next(None, "http://a.example/?file=....//sealed".into()).unwrap();
        assert!(second.dimensions() == (600, 320) && second != first);
        assert_eq!(framed.next(Some(red()), "http://a.example/?file=....//sealed".into()).unwrap(), second);
    }

    #[test]
    fn an_address_gives_no_password_away() {
        assert_eq!(plain("http://me:secret@a.example:80/b?c=d@e"), "http://a.example:80/b?c=d@e");
        assert_eq!(plain("http://127.0.0.1:5000/chart?file=....//sealed/flag.txt"), "http://127.0.0.1:5000/chart?file=....//sealed/flag.txt");
        assert_eq!((plain("about:blank").as_str(), plain("file:///tmp/a.html").as_str()), ("", "file:///tmp/a.html"));
    }
}
