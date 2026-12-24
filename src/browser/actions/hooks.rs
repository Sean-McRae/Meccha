//! Engine-side state the built-in actions share with other packages,
//! kept in `DaemonState::ext::<EngineHooks>()`:
//!
//! - `original_viewport_size`: browser-use `_original_viewport_size`, the
//!   page-info viewport of the last state capture (DOMWatchdog sets it);
//!   the page scroll gesture centres on it, else on the live layout
//!   viewport.
//!
//! `downloaded_files` and the downloads folder belong to the session's
//! DownloadsWatchdog (the net package `net::downloads`).

use std::sync::Mutex;

/// What `navigate`'s health check needs from a browser-state summary.
#[derive(Debug, Clone, PartialEq)]
pub struct StateSummary {
    /// `state.url`.
    pub url: String,
    /// `state.dom_state._root is None`.
    pub root_is_none: bool,
    /// `not state.dom_state.llm_representation().strip()`.
    pub llm_representation_empty: bool,
}

#[derive(Default)]
pub struct EngineHooks {
    original_viewport_size: Mutex<Option<(f64, f64)>>,
}

impl EngineHooks {
    /// browser-use: BrowserSession._original_viewport_size (set on state capture)
    pub fn set_original_viewport_size(&self, width: f64, height: f64) {
        *self.original_viewport_size.lock().unwrap() = Some((width, height));
    }
    pub fn original_viewport_size(&self) -> Option<(f64, f64)> {
        *self.original_viewport_size.lock().unwrap()
    }
}
