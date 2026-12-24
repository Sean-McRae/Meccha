//! Per-browser-session input state.
//!
//! The contract hangs `_meccha_mouse_pos` and `_meccha_held_mods` off the
//! `BrowserSession` object, so a new `/start` (a new session object) starts
//! from nothing. Here they live in [`DaemonState::ext`] keyed by the
//! [`BrowserInstance`] they belong to: the first access for a different
//! instance resets them.
//!
//! Process-global (like the contract's module dicts, surviving /stop -> /start):
//! the key release times (`keys::KEY_RELEASED_AT`) and the OOPIF session
//! cache (`frames::OOPIF_SESSIONS`). The screenshot counter belongs to the contract's
//! per-/start tool registry, so it lives here too.

use super::super::daemon_state::DaemonState;
use super::super::session::BrowserInstance;
use super::super::traits::ActionCtx;
use super::num::PyNum;
use std::sync::{Arc, Mutex, Weak};

#[derive(Default)]
struct Inner {
    owner: Weak<BrowserInstance>,
    /// Where the last raw mouse action left the
    /// dispatched cursor (`None` until the first one).
    mouse_pos: Option<(PyNum, PyNum)>,
    /// Modifier bits held via `key_down`.
    held_mods: i64,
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

/// `getattr(browser_session, '_meccha_mouse_pos', None)`.
pub fn mouse_pos(ctx: &ActionCtx) -> Option<(PyNum, PyNum)> {
    input_state(&ctx.state).with(&ctx.instance, |s| s.mouse_pos)
}

/// `browser_session._meccha_mouse_pos = (x, y)`.
pub fn set_mouse_pos(ctx: &ActionCtx, x: PyNum, y: PyNum) {
    input_state(&ctx.state).with(&ctx.instance, |s| s.mouse_pos = Some((x, y)));
}

/// `getattr(browser_session, '_meccha_held_mods', 0)`.
pub fn held_mods(ctx: &ActionCtx) -> i64 {
    input_state(&ctx.state).with(&ctx.instance, |s| s.held_mods)
}

/// `browser_session._meccha_held_mods = bits`.
pub fn set_held_mods(ctx: &ActionCtx, bits: i64) {
    input_state(&ctx.state).with(&ctx.instance, |s| s.held_mods = bits);
}

/// The held modifiers of `instance` (for a daemon-side reader).
pub fn held_mods_for(state: &DaemonState, instance: &Arc<BrowserInstance>) -> i64 {
    input_state(state).with(instance, |s| s.held_mods)
}
