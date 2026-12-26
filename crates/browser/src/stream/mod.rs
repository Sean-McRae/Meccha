//! The running film of a page: Chrome pushes a picture whenever it draws
//! one, and `play` puts the ones it needs into its strip.
//!
//! - [`frames`]: the latest pushed frame, and waiting for a newer one.
//! - [`screencast`]: the one shared CDP screencast: who needs it, which tab
//!   it films, frame acks.

pub mod frames;
pub mod screencast;

use crate::daemon_state::DaemonState;
use std::sync::Arc;

pub use frames::FrameStore;
pub use screencast::{screencast_acquire, screencast_acquire_watched, screencast_release, screencast_retarget};

/// The stream package's part of the daemon state (`DaemonState::ext`).
#[derive(Default)]
pub struct StreamState {
    /// `_LATEST_FRAME`, `_FRAME_EVENT`.
    pub frames: FrameStore,
    /// `_SCREENCAST_CDP`, `_STREAM_CLIENTS`.
    pub cast: screencast::Cast,
}

/// The stream package's state for a daemon.
pub fn stream_state(state: &DaemonState) -> Arc<StreamState> {
    state.ext::<StreamState>()
}
