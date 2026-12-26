//! The pushed-frame store (`_LATEST_FRAME`, `_FRAME_EVENT`).
//!
//! # Pulse semantics (MUST PRESERVE)
//!
//! Frames arrive on another task, so a waiter names the frame id it last
//! looked at and [`FrameStore::wait_frame_after`] returns once a frame with
//! a newer id has been pushed. A bare `Notify::notify_waiters` would leave a
//! window between reading a frame and starting to wait.

use crate::daemon_state::now;
use crate::traits::{ActionError, Frame};
use base64::Engine as _;
use image::RgbImage;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

/// The frame store. One per daemon (`StreamState::frames`).
#[derive(Default)]
pub struct FrameStore {
    latest: Mutex<Option<Frame>>,
    pulse: Notify,
}

/// Decode a base64 JPEG the way `Image.open(...).convert('RGB')` does.
pub fn decode_frame(data: &str) -> Result<RgbImage, ActionError> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .map_err(|e| ActionError::new("binascii.Error", e.to_string()))?;
    image::load_from_memory(&bytes)
        .map(|im| im.to_rgb8())
        .map_err(|_| ActionError::new("PIL.UnidentifiedImageError", "cannot identify image file"))
}

impl FrameStore {
    /// This is the latest frame now; waiters wake.
    pub fn push(&self, data: String, meta: Value) {
        {
            let mut latest = self.latest.lock().unwrap();
            let id = latest.as_ref().map_or(0, |f| f.id) + 1;
            *latest = Some(Frame { id, ts: now(), data: Arc::new(data), meta });
        }
        self.pulse.notify_waiters();
    }

    /// The latest frame's id, 0 before the first.
    pub fn id(&self) -> u64 {
        self.latest.lock().unwrap().as_ref().map_or(0, |f| f.id)
    }

    /// The latest frame's `Page.screencastFrame.metadata`.
    pub fn meta(&self) -> Value {
        self.latest.lock().unwrap().as_ref().map_or_else(|| json!({}), |f| f.meta.clone())
    }

    pub fn frame(&self) -> Option<Frame> {
        self.latest.lock().unwrap().clone()
    }

    /// Wait until a frame newer than `seen_id` has been pushed (the pulse
    /// rule, see the module docs). True if one was, false on timeout.
    pub async fn wait_frame_after(&self, seen_id: u64, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.pulse.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.id() > seen_id {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return self.id() > seen_id;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn jpeg_b64(img: &RgbImage) -> String {
        let mut buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Jpeg).unwrap();
        base64::engine::general_purpose::STANDARD.encode(buf.into_inner())
    }

    #[tokio::test]
    async fn a_waiter_wakes_for_a_newer_frame_only() {
        let st = Arc::new(FrameStore::default());
        assert!(st.frame().is_none() && st.id() == 0 && st.meta() == json!({}));
        st.push(jpeg_b64(&RgbImage::from_pixel(8, 4, Rgb([255, 0, 0]))), json!({"deviceWidth": 4}));
        let first = st.frame().unwrap();
        assert_eq!((first.id, st.meta()), (1, json!({"deviceWidth": 4})));
        assert!(decode_frame(&first.data).unwrap().get_pixel(0, 0).0[0] > 200);
        // One that started before a push wakes; one starting after the newest
        // frame does not see it.
        let w = {
            let st = st.clone();
            tokio::spawn(async move { st.wait_frame_after(1, Duration::from_secs(5)).await })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        st.push("x".into(), json!({}));
        assert!(w.await.unwrap());
        assert!(st.wait_frame_after(1, Duration::ZERO).await);
        assert!(!st.wait_frame_after(2, Duration::from_millis(30)).await);
        assert_eq!(decode_frame("x").unwrap_err().type_name, "binascii.Error");
    }
}
