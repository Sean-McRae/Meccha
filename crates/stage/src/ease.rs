//! Curves for motions, and colors between two colors.

use std::time::{Duration, Instant};

pub type Rgb = (u8, u8, u8);

/// Fast at first, then settling: how everything here arrives.
pub fn out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// Slow, fast, slow: for something that comes back again.
pub fn in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// How far a motion that began at `start` is, from 0 to 1.
pub fn progress(start: Instant, now: Instant, length: Duration) -> f32 {
    if length.is_zero() {
        return 1.0;
    }
    (now.saturating_duration_since(start).as_secs_f32() / length.as_secs_f32()).min(1.0)
}

pub fn mix(from: Rgb, to: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    let part = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    (part(from.0, to.0), part(from.1, to.1), part(from.2, to.2))
}
