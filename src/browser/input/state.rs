//! Per-browser-session input state (Part D §1 "Per-session state").
//!
//! Pyris hangs `_pyris_mouse_pos` and `_pyris_held_mods` off the
//! `BrowserSession` object, so a new `/start` (a new session object) starts
//! from nothing. Here they live in [`DaemonState::ext`] keyed by the
//! [`BrowserInstance`] they belong to: the first access for a different
//! instance resets them.
//!
//! Process-global (like Pyris's module dicts, surviving /stop -> /start):
//! the key release times (`keys::KEY_RELEASED_AT`) and the OOPIF session
//! cache (`frames::OOPIF_SESSIONS`). The screenshot counter belongs to Pyris's
//! per-/start tool registry, so it lives here too.

use super::super::daemon_state::DaemonState;
use super::super::session::BrowserInstance;
use super::super::traits::ActionCtx;
use super::num::PyNum;
use std::sync::{Arc, Mutex, Weak};

#[derive(Default)]
struct Inner {
    owner: Weak<BrowserInstance>,
    /// pyris: `_pyris_mouse_pos`: where the last raw mouse action left the
    /// dispatched cursor (`None` until the first one).
    mouse_pos: Option<(PyNum, PyNum)>,
    /// pyris: `_pyris_held_mods`: modifier bits held via `key_down`.
    held_mods: i64,
    /// pyris: `make_tools`'s `_shot_seq` (one tool registry per /start).
    shot_seq: u64,
}

/// The per-session raw input state.
#[derive(Default)]
pub struct InputState(Mutex<Inner>);

impl InputState {
    fn with<T>(&self, inst: &Arc<BrowserInstance>, f: impl FnOnce(&mut Inner) -> T) -> T {
        let mut g = self.0.lock().unwrap();
        if !std::ptr::eq(g.owner.as_ptr(), Arc::as_ptr(inst)) {
            *g = Inner {
                owner: Arc::downgrade(inst),
                ..Default::default()
            };
        }
        f(&mut g)
    }
}

fn input_state(state: &DaemonState) -> Arc<InputState> {
    state.ext::<InputState>()
}

/// pyris: `getattr(browser_session, '_pyris_mouse_pos', None)`.
pub fn mouse_pos(ctx: &ActionCtx) -> Option<(PyNum, PyNum)> {
    input_state(&ctx.state).with(&ctx.instance, |s| s.mouse_pos)
}

/// pyris: `browser_session._pyris_mouse_pos = (x, y)`.
pub fn set_mouse_pos(ctx: &ActionCtx, x: PyNum, y: PyNum) {
    input_state(&ctx.state).with(&ctx.instance, |s| s.mouse_pos = Some((x, y)));
}

/// pyris: `getattr(browser_session, '_pyris_held_mods', 0)`.
pub fn held_mods(ctx: &ActionCtx) -> i64 {
    input_state(&ctx.state).with(&ctx.instance, |s| s.held_mods)
}

/// pyris: `browser_session._pyris_held_mods = bits`.
pub fn set_held_mods(ctx: &ActionCtx, bits: i64) {
    input_state(&ctx.state).with(&ctx.instance, |s| s.held_mods = bits);
}

/// The held modifiers of `instance` (for a daemon-side reader).
pub fn held_mods_for(state: &DaemonState, instance: &Arc<BrowserInstance>) -> i64 {
    input_state(state).with(instance, |s| s.held_mods)
}

/// pyris: `_shot_seq['n'] += 1`, returning the new value.
pub fn next_shot_seq(ctx: &ActionCtx) -> u64 {
    input_state(&ctx.state).with(&ctx.instance, |s| {
        s.shot_seq += 1;
        s.shot_seq
    })
}
