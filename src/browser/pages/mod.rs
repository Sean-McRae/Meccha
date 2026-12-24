//! WP6 Frames, tabs, focus and page JS (spec Part C §4, F §3.4-§3.5).
//!
//! | Pyris / browser-use | Rust |
//! |---|---|
//! | `frames`, `_frame_tree`, `_oopif_target_frames`, `_frame_targets` | [`frames`] |
//! | `js`, `_frame_world` (local copy until WP3 lands) | [`js`] |
//! | `focus`, `_FOCUS_JS` | [`focus`] |
//! | `tabs`, browser-use `get_tabs` | [`tabs`] |
//! | `AboutBlankWatchdog` | [`aboutblank`] |
//!
//! The routes are installed by `net::register` with the rest of WP6.

pub mod aboutblank;
pub mod focus;
pub mod frames;
pub mod js;
pub mod tabs;

use super::net::PyException;
use super::session::{BrowserInstance, Page};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

/// browser-use `get_or_create_cdp_session(focus=True)` with no target: the
/// agent-focused tab (recovering focus when it is gone), resumed if it is
/// waiting for a debugger (bounded to 3 s, errors ignored).
pub async fn focused_session(instance: &Arc<BrowserInstance>) -> Result<Page, PyException> {
    let page = instance.focused_page().await?;
    let _ = page
        .send_timeout(
            "Runtime.runIfWaitingForDebugger",
            Value::Null,
            Duration::from_secs(3),
        )
        .await;
    Ok(page)
}
