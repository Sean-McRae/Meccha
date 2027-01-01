//! A screen of its own for an agent: a desktop that nobody else sees, with
//! its own windows, pointer, keyboard and clipboard. The person's screen,
//! pointer, keyboard focus and clipboard stay as they are, and two agents
//! with a screen each know nothing of the other.
//!
//! - Linux ([`linux`]): a display without a monitor (Xvfb), where that
//!   program is installed.
//! - Windows ([`windows`]): a desktop of Windows that is never shown.
//! - Elsewhere there is none, and it is said so.
//!
//! Programs started on such a screen end with it, and only those: each
//! system tells them by where they were started, never by their name.

use crate::{worker, Backend, Desk, Result};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use self::linux::Place;
#[cfg(target_os = "linux")]
use self::linux::Screen;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use self::windows::{runs, start};
#[cfg(windows)]
pub use self::windows::helper;
#[cfg(windows)]
use self::windows::Screen;

#[cfg(not(any(target_os = "linux", windows)))]
struct Screen;

#[cfg(not(any(target_os = "linux", windows)))]
impl Screen {
    fn open() -> Result<Screen> {
        Err(if cfg!(target_os = "macos") { "macOS has no second screen that a program could open for itself" } else { "this system has none that Meccha knows how to open" }.into())
    }
    fn told(&self) -> String {
        String::new()
    }
    fn lives(&self) -> bool {
        false
    }
    fn desk(&self) -> Result<Box<dyn Desk>> {
        Err("there is no such screen".into())
    }
}

static OPEN: Mutex<Option<HashMap<String, Arc<Screen>>>> = Mutex::new(None);
/// One is opened after the other.
static OPENING: Mutex<()> = Mutex::new(());

fn all() -> MutexGuard<'static, Option<HashMap<String, Arc<Screen>>>> {
    OPEN.lock().unwrap_or_else(|p| p.into_inner())
}

fn get(id: &str) -> Option<Arc<Screen>> {
    all().as_ref().and_then(|a| a.get(id).cloned())
}

/// Open the screen of this name, unless it is there. What is to know of it,
/// in words for the agent. Takes a moment; blocks.
pub fn open(id: &str) -> Result<String> {
    let _one = OPENING.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(s) = get(id) {
        if s.lives() {
            return Ok(s.told());
        }
        close(id);
    }
    let s = Screen::open()?;
    let told = s.told();
    all().get_or_insert_with(HashMap::new).insert(id.into(), Arc::new(s));
    Ok(told)
}

/// Whether it is open and works.
pub fn is_open(id: &str) -> bool {
    get(id).is_some_and(|s| s.lives())
}

/// Close it, and end what was started there. Whether it was there.
pub fn close(id: &str) -> bool {
    worker::end(&Backend::Own(id.into()));
    let gone = all().as_mut().and_then(|a| a.remove(id));
    gone.is_some()
}

pub fn close_all() {
    let ids: Vec<String> = all().iter().flatten().map(|(id, _)| id.clone()).collect();
    // Side by side: each may wait for its programs to end.
    std::thread::scope(|s| {
        for id in &ids {
            s.spawn(|| close(id));
        }
    });
}

pub(crate) fn desk(id: &str) -> Result<Box<dyn Desk>> {
    get(id).ok_or("this screen of your own is closed")?.desk()
}
