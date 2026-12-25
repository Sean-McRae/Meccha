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

/// Hold `page` with a newly drawn frame on screen. `None` when it draws
/// nothing by itself (it is untouched then), or cannot answer.
pub async fn hold(page: &Page) -> Option<Held> {
    let work = async {
        page.evaluate(HOLD_JS).await.ok()?;
        page.evaluate(&format!("{KEY}.step(1)")).await.ok()?.as_u64()
    };
    let held = Held(page.clone());
    match tokio::time::timeout(PATIENCE, work).await {
        Ok(Some(waiting)) if waiting > 0 => Some(held),
        _ => {
            held.release().await;
            None
        }
    }
}

impl Held {
    /// Let the page go on. (Dropped without it, the page does so itself.)
    pub async fn release(self) {
        let js = format!("{KEY} && {KEY}.release()");
        let _ = tokio::time::timeout(PATIENCE, self.0.evaluate(&js)).await;
    }
}
