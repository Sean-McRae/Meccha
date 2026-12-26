//! The page's drawing held for the moment of a look.
//!
//! A page that draws by itself slower than it is asked to keeps the renderer
//! and the script busy without end: every picture and every read waits behind
//! frames nobody looks at. Held, it draws one frame, is looked at, goes on.
//! The page's own `requestAnimationFrame` is back before the call returns.

use crate::session::Page;
use crate::daemon_state::DaemonState;
use std::collections::HashSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const HOLD_JS: &str = include_str!("hold.js");
const KEY: &str = "window[Symbol.for('meccha.hold')]";
/// Longest wait for the page to take the hold and draw its frame.
const PATIENCE: Duration = Duration::from_secs(4);

/// Longer than this for a frame, and a page is read faster standing still.
const SLOW: Duration = Duration::from_millis(250);

/// The page, and whether it was held by nobody before.
pub struct Held(Page, bool);

/// Pages known to draw by themselves.
#[derive(Default)]
struct Drawn(Mutex<HashSet<String>>);

/// `target` was found drawing by itself, or not.
pub(super) fn draws(state: &DaemonState, target: &str, does: bool) {
    let drawn = state.ext::<Drawn>();
    let mut drawn = drawn.0.lock().unwrap();
    if does {
        drawn.insert(target.to_string());
    } else {
        drawn.remove(target);
    }
}

/// What a page does when it is asked to hold its drawing.
pub enum Drawing {
    /// It draws nothing by itself, and is untouched.
    None,
    /// Held, with a newly drawn frame on screen.
    Held(Held),
    /// It did not answer in time: busy, most likely with drawing.
    Unknown,
}

/// Hold `page` with a newly drawn frame on screen.
pub async fn hold(page: &Page) -> Drawing {
    let work = async {
        page.evaluate(HOLD_JS).await.ok()?;
        page.evaluate(&format!("{KEY}.step(1)")).await.ok()?.as_u64()
    };
    let held = Held(page.clone(), true);
    let answer = tokio::time::timeout(PATIENCE, work).await;
    if let Ok(Some(1..)) = answer {
        return Drawing::Held(held);
    }
    held.release().await;
    if answer.is_ok() { Drawing::None } else { Drawing::Unknown }
}

/// Let `page` draw nothing more for now, so that what it is asked is not
/// answered between two slow frames.
pub async fn hush(page: &Page) -> Held {
    let before = tokio::time::timeout(PATIENCE, page.evaluate(HOLD_JS)).await;
    Held(page.clone(), !before.is_ok_and(|b| b.is_ok_and(|b| b == 2)))
}

/// A page whose frames take long draws one more and then stands still, for
/// everything it is about to be asked; `None` for any other page, and where
/// somebody may be watching.
pub async fn calm(state: &DaemonState, page: &Page) -> Option<Held> {
    let headless = state.instance().is_some_and(|i| i.is_alive() && i.headless());
    if !headless || !super::super::stream::stream_state(state).cast.no_consumers() {
        return None;
    }
    let known = state.ext::<Drawn>().0.lock().unwrap().contains(page.target_id());
    if std::env::var_os("MECCHA_TRY_NO_HOLD").is_some() {
        return None;
    }
    let asked = Instant::now();
    let held = hush(page).await;
    if known || asked.elapsed() >= SLOW {
        // Only a whole frame tells: just woken, the page answers before its
        // first. One drawn while it was asked to hold counts.
        let left = tokio::time::timeout(PATIENCE, page.evaluate(&format!("{KEY}.step(1)"))).await;
        let does = match &left {
            Ok(Ok(n)) => n.as_u64() > Some(0),
            Ok(Err(_)) => false,
            Err(_) => true,
        };
        draws(state, page.target_id(), does);
        if does && asked.elapsed() >= SLOW {
            return Some(held);
        }
    }
    held.release().await;
    None
}

/// Whether `page` rests (see [`super::rest`]) with a frame to draw. A frame
/// still on its way when it was put to rest is waited for.
pub async fn rests(page: &Page) -> bool {
    let js = format!("{KEY} && {KEY}.resting ? {KEY}.waiting() || {KEY}.step(0) : 0");
    tokio::time::timeout(PATIENCE, page.evaluate(&js)).await.is_ok_and(|r| r.is_ok_and(|v| v.as_u64() > Some(0)))
}

impl Held {
    /// Let the page go on in a moment, so that one put to rest right after
    /// does not draw in between. Only where nobody watches.
    pub async fn ease(self) {
        if !self.1 {
            return;
        }
        let js = format!("{KEY} && !{KEY}.resting && {KEY}.ease()");
        let _ = tokio::time::timeout(PATIENCE, self.0.evaluate(&js)).await;
    }

    /// Let the page go on. (Dropped without it, the page does so itself.)
    pub async fn release(self) {
        if !self.1 {
            return;
        }
        let js = format!("{KEY} && !{KEY}.resting && {KEY}.release()");
        let _ = tokio::time::timeout(PATIENCE, self.0.evaluate(&js)).await;
    }
}
