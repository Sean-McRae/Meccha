//! The browser layer's error type.

use super::cdp::CdpError;
use serde_json::Value;

/// Everything that can go wrong above the raw CDP connection.
#[derive(Debug, Clone, thiserror::Error)]
pub enum BrowserError {
    /// No Chrome/Chromium binary was found; the text says how to get one.
    #[error("{0}")]
    ChromeNotFound(String),
    /// Chrome was found but could not be started or did not answer.
    #[error("browser launch failed: {0}")]
    Launch(String),
    /// The machine has no memory for one more browser; the text says so.
    #[error("{0}")]
    NoRoom(String),
    /// The browser process is gone (crashed, killed, closed). The next
    /// [`super::Browser::start`] launches a fresh one; pages from the dead
    /// one stay dead.
    #[error("the browser is not running: {0}")]
    BrowserDead(String),
    /// The tab or frame target no longer exists (closed, crashed, detached).
    #[error("target {target_id} is gone: {reason}")]
    TargetGone { target_id: String, reason: String },
    /// The page threw. `text` is the exception's description (stack
    /// included when Chrome gives one); `details` is CDP's
    /// `exceptionDetails` verbatim.
    #[error("JavaScript exception: {text}")]
    Js { text: String, details: Box<Value> },
    /// `Page.navigate` reported an error (`net::ERR_NAME_NOT_RESOLVED`, ...).
    #[error("navigation to {url} failed: {reason}")]
    Navigation { url: String, reason: String },
    /// A bounded wait ran out.
    #[error("timed out: {0}")]
    Timeout(String),
    /// A CDP command failed (protocol error, timeout, closed connection).
    #[error(transparent)]
    Cdp(#[from] CdpError),
    /// Filesystem or process I/O.
    #[error("{0}")]
    Io(String),
}

impl From<std::io::Error> for BrowserError {
    fn from(e: std::io::Error) -> Self {
        BrowserError::Io(e.to_string())
    }
}

impl BrowserError {
    /// The browser itself is gone (as opposed to one tab or one command).
    pub fn is_browser_dead(&self) -> bool {
        matches!(self, BrowserError::BrowserDead(_))
            || matches!(self, BrowserError::Cdp(CdpError::Closed(_)))
    }
    pub fn is_timeout(&self) -> bool {
        matches!(self, BrowserError::Timeout(_))
            || matches!(self, BrowserError::Cdp(CdpError::Timeout { .. }))
    }
}

pub type Result<T, E = BrowserError> = std::result::Result<T, E>;
