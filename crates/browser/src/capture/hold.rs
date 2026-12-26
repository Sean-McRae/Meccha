//! The page's drawing held for the moment of a look.
//!
//! A page that draws by itself slower than it is asked to keeps the renderer
//! and the script busy without end: every picture and every read waits behind
//! frames nobody looks at. Held, it draws one frame, is looked at, goes on.
//! The page's own `requestAnimationFrame` is back before the call returns.

use crate::session::Page;
use std::time::Duration;

const HOLD_JS: &str = include_str!("hold.js");
const KEY: &str = "window[Symbol.for('meccha.hold')]";
/// Longest wait for the page to take the hold and draw its frame.
const PATIENCE: Duration = Duration::from_secs(4);

pub struct Held(Page);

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
    let held = Held(page.clone());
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
    let _ = tokio::time::timeout(PATIENCE, page.evaluate(HOLD_JS)).await;
    Held(page.clone())
}

/// Whether `page` rests (see [`super::rest`]) with a frame to draw. A frame
/// still on its way when it was put to rest is waited for.
pub async fn rests(page: &Page) -> bool {
    let js = format!("{KEY} && {KEY}.resting ? {KEY}.waiting() || {KEY}.step(0) : 0");
    tokio::time::timeout(PATIENCE, page.evaluate(&js)).await.is_ok_and(|r| r.is_ok_and(|v| v.as_u64() > Some(0)))
}

impl Held {
    /// Let the page go on. (Dropped without it, the page does so itself.)
    pub async fn release(self) {
        let js = format!("{KEY} && !{KEY}.resting && {KEY}.release()");
        let _ = tokio::time::timeout(PATIENCE, self.0.evaluate(&js)).await;
    }
}
