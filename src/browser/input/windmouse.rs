//! WindMouse: a curved, variable-speed cursor path instead of a straight
//! constant-velocity line, the "robotic" signature naive automation gets
//! fingerprinted on (Part D §2). Gravity pulls toward the destination; wind
//! adds random lateral drift that damps out on approach. Reimplemented from
//! the algorithm (Pyris ported AsfhtgkDavid/windmouse `wind_mouse()` the same
//! way rather than depend on the GPL package).
//!
//! The process-wide generator is seedable ([`seed`]) so tests can reproduce
//! a path; production seeds it from the OS.

use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use std::sync::{LazyLock, Mutex};

/// pyris: `_WIND_GRAVITY`.
pub const WIND_GRAVITY: f64 = 9.0;
/// pyris: `_WIND_WIND`.
pub const WIND_WIND: f64 = 3.0;
/// pyris: `_WIND_MAX_STEP`.
pub const WIND_MAX_STEP: f64 = 15.0;
/// pyris: `_WIND_DAMPED_DISTANCE`.
pub const WIND_DAMPED_DISTANCE: f64 = 12.0;
/// pyris: `_WIND_TICK_DELAY`: per-waypoint sleep range, seconds.
pub const WIND_TICK_DELAY: (f64, f64) = (0.002, 0.006);

static RNG: LazyLock<Mutex<StdRng>> = LazyLock::new(|| Mutex::new(rand::make_rng()));

/// Reseed the process-wide generator (tests).
pub fn seed(seed: u64) {
    *RNG.lock().unwrap() = StdRng::seed_from_u64(seed);
}

/// Run `f` with the process-wide generator.
pub fn with_rng<T>(f: impl FnOnce(&mut StdRng) -> T) -> T {
    f(&mut RNG.lock().unwrap())
}

/// Python `random.random()`: uniform in [0, 1).
fn random(rng: &mut StdRng) -> f64 {
    rng.random::<f64>()
}

/// Python `random.uniform(a, b)`: `a + (b - a) * random()`.
pub fn uniform(rng: &mut StdRng, a: f64, b: f64) -> f64 {
    a + (b - a) * random(rng)
}

/// One WindMouse tick sleep, `uniform(0.002, 0.006)` from the shared generator.
pub fn tick_delay() -> f64 {
    with_rng(|r| uniform(r, WIND_TICK_DELAY.0, WIND_TICK_DELAY.1))
}

/// pyris: `_wind_mouse_path(sx, sy, ex, ey)`: integer waypoints along a
/// WindMouse curve, from the shared generator.
pub fn wind_mouse_path(sx: f64, sy: f64, ex: f64, ey: f64) -> Vec<(i64, i64)> {
    with_rng(|r| wind_mouse_path_with(r, sx, sy, ex, ey))
}

/// pyris: `_wind_mouse_path` with an explicit generator. Draw order matches
/// Pyris: the two wind draws (far branch), the max-step draw (near branch,
/// only when below 3), then the clip draw. Yields nothing when the start is
/// within 1 px of the end; the last waypoint need not equal the end (callers
/// finish at the exact target themselves).
pub fn wind_mouse_path_with(rng: &mut StdRng, sx: f64, sy: f64, ex: f64, ey: f64) -> Vec<(i64, i64)> {
    let (mut sx, mut sy) = (sx, sy);
    // The start values may be floats; waypoints are ints compared numerically.
    let (mut cur_x, mut cur_y) = (sx, sy);
    let (mut veloc_x, mut veloc_y, mut wind_x, mut wind_y) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let mut max_step = WIND_MAX_STEP;
    let sqrt3 = 3f64.sqrt();
    let sqrt5 = 5f64.sqrt();
    let mut out = Vec::new();
    loop {
        let dist = (ex - sx).hypot(ey - sy);
        // `while dist >= 1` (a NaN distance ends the loop, as in Python).
        if dist.is_nan() || dist < 1.0 {
            break;
        }
        let wind_now = WIND_WIND.min(dist);
        if dist >= WIND_DAMPED_DISTANCE {
            wind_x = wind_x / sqrt3 + (2.0 * random(rng) - 1.0) * wind_now / sqrt5;
            wind_y = wind_y / sqrt3 + (2.0 * random(rng) - 1.0) * wind_now / sqrt5;
        } else {
            wind_x /= sqrt3;
            wind_y /= sqrt3;
            if max_step < 3.0 {
                max_step = random(rng) * 3.0 + 3.0;
            } else {
                max_step /= sqrt5;
            }
        }
        veloc_x += wind_x + WIND_GRAVITY * (ex - sx) / dist;
        veloc_y += wind_y + WIND_GRAVITY * (ey - sy) / dist;
        let veloc_mag = veloc_x.hypot(veloc_y);
        if veloc_mag > max_step {
            let clip = max_step / 2.0 + random(rng) * max_step / 2.0;
            veloc_x = veloc_x / veloc_mag * clip;
            veloc_y = veloc_y / veloc_mag * clip;
        }
        sx += veloc_x;
        sy += veloc_y;
        // Python `round()`: nearest int, ties to even.
        let move_x = sx.round_ties_even();
        let move_y = sy.round_ties_even();
        if (move_x, move_y) != (cur_x, cur_y) {
            cur_x = move_x;
            cur_y = move_y;
            out.push((move_x as i64, move_y as i64));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeded_paths_reproduce_and_converge() {
        let mut a = StdRng::seed_from_u64(7);
        let mut b = StdRng::seed_from_u64(7);
        let p1 = wind_mouse_path_with(&mut a, 40.0, 40.0, 900.0, 760.0);
        let p2 = wind_mouse_path_with(&mut b, 40.0, 40.0, 900.0, 760.0);
        assert_eq!(p1, p2);
        assert!(p1.len() > 30, "a long move takes many ticks: {}", p1.len());
        let (lx, ly) = *p1.last().unwrap();
        assert!((lx - 900).abs() <= 2 && (ly - 760).abs() <= 2, "{lx},{ly}");
        // Consecutive waypoints always differ and steps stay within max_step.
        for w in p1.windows(2) {
            assert_ne!(w[0], w[1]);
            let d = (((w[1].0 - w[0].0).pow(2) + (w[1].1 - w[0].1).pow(2)) as f64).sqrt();
            assert!(d <= WIND_MAX_STEP + 1.5, "{d}");
        }
        // A curve, not a straight line: some waypoint strays off the chord.
        let off = p1.iter().any(|&(x, y)| {
            let (dx, dy) = (860.0, 720.0);
            ((x as f64 - 40.0) * dy - (y as f64 - 40.0) * dx).abs() / dx.hypot(dy) > 2.0
        });
        assert!(off, "path is a straight line");
    }

    #[test]
    fn within_a_pixel_yields_nothing() {
        let mut r = StdRng::seed_from_u64(1);
        assert!(wind_mouse_path_with(&mut r, 10.0, 10.0, 10.5, 10.5).is_empty());
        assert!(wind_mouse_path_with(&mut r, 10.0, 10.0, 10.0, 10.0).is_empty());
        // A float start whose rounded first step equals it still moves on.
        let p = wind_mouse_path_with(&mut r, 10.4, 10.0, 30.0, 10.0);
        assert!(!p.is_empty());
    }

    #[test]
    fn tick_delay_in_range() {
        seed(3);
        for _ in 0..100 {
            let d = tick_delay();
            assert!((0.002..0.006).contains(&d), "{d}");
        }
    }
}
