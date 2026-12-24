//! The Chrome a test may start, for the browser suites and the library's
//! own live tests (`browser::control::testkit`).

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::{Condvar, Mutex};

/// Chromes at once in one test binary. The tests mostly wait on theirs, but
/// each takes about 200 MB and a share of the cores: with one per test thread
/// beside other builds the machine swapped, and no Chrome answered within its
/// 30 s.
const CHROMES: usize = 8;

static FREE: Mutex<usize> = Mutex::new(CHROMES);
static FREED: Condvar = Condvar::new();

struct Slot;

impl Slot {
    fn take() -> Slot {
        let mut free = FREED.wait_while(FREE.lock().unwrap(), |free| *free == 0).unwrap();
        *free -= 1;
        Slot
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        *FREE.lock().unwrap() += 1;
        FREED.notify_one();
    }
}

thread_local! {
    /// Each test has its own thread, so its slot is free when it has ended.
    static SLOT: RefCell<Option<Slot>> = const { RefCell::new(None) };
}

/// The Chrome to test with, once this test may start one. `None` when there
/// is none: browser tests then skip with a printed reason.
pub fn chrome(found: Result<PathBuf, impl std::fmt::Display>) -> Option<PathBuf> {
    match found {
        Ok(path) => {
            SLOT.with_borrow_mut(|slot| {
                slot.get_or_insert_with(Slot::take);
            });
            Some(path)
        }
        Err(e) => {
            eprintln!("SKIP: no Chrome available for browser tests: {e}");
            None
        }
    }
}
