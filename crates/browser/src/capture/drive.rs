//! A page played on its own clock.
//!
//! A scene that takes a second to draw cannot be played in real time: two
//! seconds of a held key are two pictures, and a game that limits how far it
//! goes in one goes nowhere. So the page is put to rest and its clock is
//! moved on by us, in steps of the same length, whatever each costs
//! (`drive.js`): its frames, the timers it sets meanwhile, `Date` and the
//! animations of its style. What is drawn on the card is left out while
//! nobody looks, unless a later frame needs it. Sound, workers and
//! timers set before go by real time.

use super::super::daemon_state::DaemonState;
use super::super::session::Page;
use super::{hold, rest, still};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DRIVE_JS: &str = include_str!("drive.js");
const KEY: &str = "window[Symbol.for('meccha.drive')]";
/// One step, in seconds.
pub const STEP: f64 = 1.0 / 30.0;
/// Under so many pictures a second a page is not played in real time.
pub const SLOW: f64 = 12.0;
/// How long one question to the page may keep it busy, in ms: so soon it
/// stops, too, when nobody waits any more.
const TURN: u32 = 1000;
/// How often a page draws, in pictures a second.
const PACE_JS: &str = "new Promise((r) => { if (document.hidden) return r(60); const now = () => performance.now(); let a = 0, n = 0; \
    const say = () => r(n > 1 ? (n - 1) * 1000 / Math.max(1, now() - a) : 0.3), f = () => { if (!n++) a = now(); if (n > 4 || (n > 1 && now() - a > (n > 2 ? 300 : 700))) say(); else requestAnimationFrame(f); }; \
    requestAnimationFrame(f); setTimeout(say, 4000); })";

/// Put in for a page that did not answer in time.
const NOT_KNOWN: f64 = 0.2;

/// How often `page` draws in a second just now.
pub async fn pace(page: &Page) -> Option<f64> {
    tokio::time::timeout(Duration::from_secs(8), page.evaluate(PACE_JS)).await.map_or(Some(NOT_KNOWN), |r| r.ok()?.as_f64())
}

/// The same of the page in front; None too where it could not be measured.
pub async fn rate(state: &Arc<DaemonState>) -> Option<f64> {
    let inst = state.instance().filter(|i| i.is_alive())?;
    let page = inst.page(&inst.focused_target()?).await.ok()?;
    pace(&page).await.filter(|r| *r > NOT_KNOWN)
}

/// What is drawn on the way, beside what has to be.
#[derive(Clone, Copy, PartialEq)]
pub enum See {
    Nothing,
    /// The moment it ends at.
    Last,
}

/// Why a page without a loop of its own is left alone.
pub const STILL: &str = "it draws nothing by itself";

/// How far it was played.
#[derive(Clone, Default)]
pub struct Played {
    /// Seconds of its own time.
    pub at: f64,
    pub steps: u64,
    /// Steps that were drawn whole.
    pub drawn: u64,
    /// Why more than these had to be drawn, and whether that was all of it.
    pub carries: String,
    pub all: bool,
    /// Every step was asked for.
    pub whole: bool,
    /// When a picture was first made from something that was left out.
    pub doubt: Option<f64>,
    /// Since when, and why, it goes on in real time.
    pub lost: Option<(f64, String)>,
    /// What is on screen is this moment.
    fresh: bool,
}

/// A page on its own clock, until [`Own::end`].
pub struct Own {
    page: Page,
    state: Arc<DaemonState>,
    whole: bool,
    /// Before the page was last loaded, and since.
    past: Mutex<Played>,
    now: Mutex<Played>,
    /// Told how far it is, on the way.
    told: Option<Box<dyn Fn(Played) + Send + Sync>>,
    /// When its clock was taken.
    from: f64,
}

async fn start(state: &Arc<DaemonState>, page: &Page) -> Result<f64, String> {
    rest::lay(state, page).await?;
    let from = rest::now();
    match page.evaluate(DRIVE_JS).await {
        Ok(Value::Bool(true)) => Ok(from),
        _ => {
            rest::raise(state, page).await;
            Err("it does not let its clock be held".into())
        }
    }
}

impl Own {
    /// Take the clock of `page`; `whole`: every step is drawn; `loops`: only
    /// if it draws by itself. Or why not.
    pub async fn begin(state: &Arc<DaemonState>, page: &Page, whole: bool, loops: bool) -> Result<Own, String> {
        let inst = state.instance().filter(|i| i.is_alive()).ok_or("no browser")?;
        if !inst.headless() || !super::super::stream::stream_state(state).cast.no_consumers() {
            return Err("somebody may be watching it".into());
        }
        if inst.registry().get(page.target_id()).is_none_or(|t| still::local(&t.url).is_none()) {
            return Err("it is not a page of this computer".into());
        }
        let from = start(state, page).await?;
        if loops && !hold::rests(page).await {
            rest::raise(state, page).await;
            return Err(STILL.into());
        }
        // No copy of it can be brought to where it is played to.
        still::did(state, "play", &serde_json::Map::new());
        Ok(Own { page: page.clone(), state: state.clone(), whole, past: Mutex::default(), now: Mutex::default(), told: None, from })
    }

    /// Say how far it is, again and again.
    pub fn tell(&mut self, told: impl Fn(Played) + Send + Sync + 'static) {
        self.told = Some(Box::new(told));
    }

    /// Where it is.
    pub fn played(&self) -> Played {
        let (past, now) = (self.past.lock().unwrap(), self.now.lock().unwrap());
        Played {
            at: past.at + now.at,
            steps: past.steps + now.steps,
            drawn: past.drawn + now.drawn,
            carries: if now.carries.is_empty() { past.carries.clone() } else { now.carries.clone() },
            all: past.all || now.all,
            whole: self.whole,
            doubt: past.doubt.or(now.doubt.map(|at| past.at + at)),
            lost: past.lost.clone(),
            fresh: now.fresh,
        }
    }

    /// Whether what is on screen is where the clock stands.
    pub fn fresh(&self) -> bool {
        self.now.lock().unwrap().fresh
    }

    /// On by `seconds` of its own time.
    pub async fn go(&self, seconds: f64, see: See) {
        let mut left = seconds;
        while left > STEP / 2.0 {
            if self.past.lock().unwrap().lost.is_some() {
                tokio::time::sleep(Duration::from_secs_f64(left)).await;
                self.past.lock().unwrap().at += left;
                return;
            }
            let (whole, last) = (self.whole, see == See::Last);
            let js = format!("{KEY} ? {KEY}.go({}, {whole}, {last}, {TURN}) : null", left * 1000.0);
            let said = self.page.evaluate(&js).await.ok().and_then(|v| serde_json::from_value::<(f64, f64, u64, u64, String, bool, bool)>(v).ok());
            let Some((at, rest, steps, drawn, carries, all, foul)) = said else {
                self.again().await;
                continue;
            };
            left = rest / 1000.0;
            let fresh = whole || all || (last && left <= STEP / 2.0);
            {
                let mut now = self.now.lock().unwrap();
                let doubt = now.doubt.or((foul && fresh).then_some(at));
                *now = Played { at, steps, drawn, carries, all, doubt, fresh, ..Played::default() };
            }
            if let Some(told) = &self.told {
                told(self.played());
            }
        }
    }

    /// The page is another one now (a link, a reload): its clock too.
    async fn again(&self) {
        let so_far = Played { fresh: false, ..self.played() };
        (*self.past.lock().unwrap(), *self.now.lock().unwrap()) = (so_far, Played::default());
        let until = Instant::now() + Duration::from_secs(10);
        let mut why = "it was loaded anew and did not answer".to_string();
        while Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if self.page.evaluate("document.readyState").await.is_ok_and(|v| v == "complete") {
                match start(&self.state, &self.page).await {
                    Ok(_) => return,
                    Err(e) => why = e,
                }
            }
        }
        let mut past = self.past.lock().unwrap();
        past.lost = Some((past.at, why));
    }

    /// What it shows now, drawn whole: a JPEG in base64.
    pub async fn picture(&self) -> Option<String> {
        if !self.fresh() {
            self.go(STEP, See::Last).await;
        }
        let r = self.page.send("Page.captureScreenshot", json!({"format": "jpeg", "quality": 85})).await.ok()?;
        r.get("data")?.as_str().map(str::to_string)
    }

    /// It stands where it was played to, as between two calls: the next wakes it.
    pub async fn end(self) -> Played {
        if !self.fresh() && self.past.lock().unwrap().lost.is_none() {
            self.go(STEP, See::Last).await;
        }
        let _ = self.page.evaluate(&format!("{KEY} && {KEY}.end()")).await;
        let p = self.played();
        rest::played(&self.state, self.page.target_id(), self.from, p.at);
        p
    }
}
