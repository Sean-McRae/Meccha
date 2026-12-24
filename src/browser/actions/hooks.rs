//! Engine-side state the built-in actions share with other packages,
//! kept in `DaemonState::ext::<EngineHooks>()`:
//!
//! - `state_summary`: browser-use `get_browser_state_summary(include_screenshot
//!   =False)` as `navigate`'s empty-DOM health check reads it. WP1/WP7 install
//!   the real DOM service here (it also refreshes the cached selector map, as
//!   browser-use's call does); without it a JS probe of the live document
//!   stands in.
//! - `downloaded_files`: browser-use `BrowserSession.downloaded_files`
//!   (appended on every `FileDownloadedEvent`; `upload_file` authorizes
//!   these paths). The click download detection records into it; WP6's
//!   download tracker should call [`EngineHooks::record_download`] too.
//! - `original_viewport_size`: browser-use `_original_viewport_size`, the
//!   page-info viewport of the last state capture (DOMWatchdog sets it);
//!   the page scroll gesture centres on it, else on the live layout
//!   viewport.
//! - `downloads_snapshot`: the DownloadsWatchdog's known-files set the
//!   click download detection uses when Chrome omits `filePath`.

use crate::browser::traits::ActionCtx;
use futures_util::future::BoxFuture;
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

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

/// browser-use `get_browser_state_summary` (WP1 implements it).
pub trait StateSummaryHook: Send + Sync {
    fn state_summary<'a>(&'a self, ctx: &'a ActionCtx) -> BoxFuture<'a, Option<StateSummary>>;
}

#[derive(Default)]
pub struct EngineHooks {
    state_summary: Mutex<Option<Arc<dyn StateSummaryHook>>>,
    downloaded_files: Mutex<Vec<String>>,
    original_viewport_size: Mutex<Option<(f64, f64)>>,
    downloads_snapshot: Mutex<Option<HashSet<String>>>,
}

impl EngineHooks {
    pub fn set_state_summary(&self, hook: Arc<dyn StateSummaryHook>) {
        *self.state_summary.lock().unwrap() = Some(hook);
    }
    pub fn state_summary_hook(&self) -> Option<Arc<dyn StateSummaryHook>> {
        self.state_summary.lock().unwrap().clone()
    }
    /// pyris: BrowserSession.on_FileDownloadedEvent (`_downloaded_files.append`)
    pub fn record_download(&self, path: &str) {
        let mut v = self.downloaded_files.lock().unwrap();
        if !v.iter().any(|p| p == path) {
            v.push(path.to_string());
        }
    }
    /// pyris: BrowserSession.downloaded_files
    pub fn downloaded_files(&self) -> Vec<String> {
        self.downloaded_files.lock().unwrap().clone()
    }
    /// pyris: BrowserSession._original_viewport_size (set on state capture)
    pub fn set_original_viewport_size(&self, width: f64, height: f64) {
        *self.original_viewport_size.lock().unwrap() = Some((width, height));
    }
    pub fn original_viewport_size(&self) -> Option<(f64, f64)> {
        *self.original_viewport_size.lock().unwrap()
    }
    /// pyris: DownloadsWatchdog._initial_downloads_snapshot — the downloads
    /// folder's file names when first looked at, plus every file the
    /// filesystem fallback has since claimed.
    pub fn downloads_snapshot(&self, dir: &Path, list: fn(&Path) -> HashSet<String>) -> HashSet<String> {
        self.downloads_snapshot
            .lock()
            .unwrap()
            .get_or_insert_with(|| list(dir))
            .clone()
    }
    pub fn store_downloads_snapshot(&self, snapshot: HashSet<String>) {
        *self.downloads_snapshot.lock().unwrap() = Some(snapshot);
    }
}
