//! The browser's page as the pictures of a film: what the browser draws of the
//! tab the agent works in, with Meccha's own pointer, also where the browser
//! has no window or others cover it. Over it stands its address: what was done
//! by going there would else have no cause to be seen.

use super::super::watch::Opens;
use crate::browser::stream::{frames::decode_frame, screencast::SizeGate};
use crate::browser::session::Filming;
use crate::browser::{BrowserInstance, Event, EventFilter, EventStream};
use image::RgbImage;
use meccha_watch::stream::{Look, Views};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::runtime::Handle;

/// Between two pictures: as often as a film takes one.
const APART: Duration = Duration::from_millis(33);
const WAIT: Duration = Duration::from_millis(100);
/// How long the browser may take to begin with a tab.
const BEGINS: Duration = Duration::from_secs(5);
/// After so long without another picture a page has come to rest.
const RESTS: Duration = Duration::from_millis(250);
/// And so long it may take until it is seen once more.
const ANSWERS: Duration = Duration::from_secs(1);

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
    Box::new(move || Ok(Box::new(Shown { rt, _film: inst.film(), inst, tab: Box::new(tab), on: None, framed: Framed { page: None, url: String::new(), over: RgbImage::new(0, 0) }, next: Instant::now() }) as Box<dyn Views>))
}

struct Shown {
    rt: Handle,
    /// Its pages do not rest between two calls meanwhile.
    _film: Filming,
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
    rest: Rest,
}

/// Of changes that follow each other quickly the browser leaves out those it
/// is not yet told were received, and never sends them afterwards: the last of
/// them, which then stands, may be among them. So a page that has come to rest
/// is looked at once more, and until then only what the last picture shows is
/// known of it, as of when it was taken.
#[derive(Default)]
struct Rest {
    since: Option<Instant>,
    asked: Option<Instant>,
    taken: Option<Instant>,
}

impl Rest {
    /// A picture came. One that is not `whole` does not say how the page is.
    fn came(&mut self, whole: bool, taken: Instant, now: Instant) {
        self.taken = Some(taken);
        let answer = whole && self.asked.take().is_some_and(|at| now.duration_since(at) < ANSWERS);
        self.since = (!answer).then_some(now);
    }

    /// Whether it is to be looked at once more now.
    fn asks(&mut self, now: Instant) -> bool {
        let rests = self.since.is_some_and(|at| now.duration_since(at) >= RESTS);
        if rests {
            (self.since, self.asked) = (None, Some(now));
        }
        rests
    }

    /// Until when it is known how the page looks.
    fn known(&self, now: Instant) -> Instant {
        let open = self.since.is_some() || self.asked.is_some_and(|at| now.duration_since(at) < ANSWERS);
        self.taken.filter(|_| open).unwrap_or(now)
    }
}

/// When the browser took a picture that came at `now`. One may have waited.
fn taken(metadata: &Value, now: Instant) -> Instant {
    /// Longer ago than this its clock is another one.
    const MOST: f64 = 2.0;
    let today = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64();
    let ago = metadata["timestamp"].as_f64().map_or(0.0, |at| (today - at).clamp(0.0, MOST));
    now.checked_sub(Duration::from_secs_f64(ago)).unwrap_or(now)
}

/// What the browser is asked for.
fn cast() -> Value {
    json!({"format": "jpeg", "quality": 90, "everyNthFrame": 1})
}

impl Shown {
    fn begin(&self, tab: String) -> Result<On, String> {
        let cdp = self.inst.cdp();
        self.rt.block_on(async {
            let begins = async {
                let session = self.inst.attach_beside(&tab).await.map_err(|e| e.to_string())?.to_string();
                let events = cdp.subscribe(EventFilter::method("Page.screencastFrame").session(session.clone()));
                tokio::spawn(crate::browser::capture::rest::filmed(self.inst.clone(), tab.clone()));
                let begun = cdp.send("Page.startScreencast", cast(), Some(&session)).await;
                let on = On { tab, session, events, gate: SizeGate::new(None), rest: Rest::default() };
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
            let whole = on.gate.admit(SizeGate::key(&e.params["metadata"]), Instant::now());
            let now = Instant::now();
            on.rest.came(whole, taken(&e.params["metadata"], now), now);
            if whole {
                newest = e.params.get("data").and_then(Value::as_str).map(str::to_string).or(newest);
            }
            event = on.events.try_recv();
        }
        if on.rest.asks(Instant::now()) {
            // Begun anew it sends how the page is now.
            for (method, how) in [("Page.stopScreencast", Value::Null), ("Page.startScreencast", cast())] {
                let _ = self.inst.cdp().hand(method, how, Some(&on.session));
            }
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
        let now = on.rest.known(Instant::now());
        self.on = Some(on);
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
    fn a_page_that_came_to_rest_is_looked_at_once_more_and_then_left_alone() {
        let (mut rest, t0) = (Rest::default(), Instant::now());
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        assert!(!rest.asks(at(0)) && rest.known(at(0)) == at(0), "nothing came yet");
        rest.came(true, at(0), at(0));
        rest.came(true, at(150), at(200));
        assert!(!rest.asks(at(300)) && rest.known(at(300)) == at(150), "it still moves");
        assert!(rest.asks(at(460)) && !rest.asks(at(900)), "once");
        assert_eq!(rest.known(at(900)), at(150), "no answer yet");
        rest.came(true, at(940), at(950));
        assert!(!rest.asks(at(9_000)) && rest.known(at(9_000)) == at(9_000), "that was the answer");
        // One of a part is no answer, and what comes much later is news.
        rest.came(true, at(10_000), at(10_000));
        assert!(rest.asks(at(10_300)));
        rest.came(false, at(10_350), at(10_350));
        assert!(rest.asks(at(10_700)));
        assert_eq!(rest.known(at(13_000)), at(13_000), "nobody waits for an answer without end");
        rest.came(true, at(14_000), at(14_000));
        assert!(rest.asks(at(14_300)));
        // A picture is as old as the browser says, unless its clock is another.
        let today = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64();
        let ago = |secs: f64| at(60_000).duration_since(taken(&json!({"timestamp": today - secs}), at(60_000))).as_secs_f64();
        assert!((ago(0.8) - 0.8).abs() < 0.3 && ago(-50.0) == 0.0 && ago(9_000.0) == 2.0);
        assert_eq!(taken(&json!({}), at(60_000)), at(60_000));
    }

    #[test]
    fn an_address_gives_no_password_away() {
        assert_eq!(plain("http://me:secret@a.example:80/b?c=d@e"), "http://a.example:80/b?c=d@e");
        assert_eq!(plain("http://127.0.0.1:5000/chart?file=....//sealed/flag.txt"), "http://127.0.0.1:5000/chart?file=....//sealed/flag.txt");
        assert_eq!((plain("about:blank").as_str(), plain("file:///tmp/a.html").as_str()), ("", "file:///tmp/a.html"));
    }
}
