//! While a list is open macOS gives every key to it, whoever opened it and
//! whatever window they type in. For that moment the keys of the person go
//! straight to the program they are in, one by one, in their order: none is
//! kept, looked at or noted.

use super::*;
use std::sync::atomic::AtomicI32;
use std::sync::mpsc::channel;
use std::sync::Arc;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFRunLoopDefaultMode: Ptr;
    fn CFMachPortCreateRunLoopSource(a: Ptr, port: Ptr, order: isize) -> Ptr;
    fn CFMachPortInvalidate(port: Ptr);
    fn CFRunLoopGetCurrent() -> Ptr;
    fn CFRunLoopAddSource(on: Ptr, source: Ptr, mode: Ptr);
    fn CFRunLoopRunInMode(mode: Ptr, seconds: f64, one: u8) -> i32;
}

type Heard = extern "C" fn(Ptr, u32, Ptr, *mut c_void) -> Ptr;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn CGEventTapCreate(at: u32, place: u32, options: u32, kinds: u64, heard: Heard, with: *mut c_void) -> Ptr;
    fn CGEventTapEnable(tap: Ptr, on: bool);
    fn CGEventGetFlags(e: Ptr) -> u64;
    fn CGEventGetIntegerValueField(e: Ptr, field: u32) -> i64;
}

/// A list still fades, and takes keys, after its entry was chosen.
const FADES: Duration = Duration::from_millis(400);

struct Way {
    /// The program the person is in.
    to: i32,
    /// What Meccha itself presses there is marked with this.
    mark: i64,
    tap: std::sync::atomic::AtomicPtr<c_void>,
    /// How many went that way.
    passed: AtomicI32,
    /// They clicked somewhere: that shuts a list, and from then on their keys
    /// go where they clicked.
    clicked: AtomicBool,
}

/// As long as this is there the person's keys go their own way.
pub(super) struct Pass {
    ends: Arc<AtomicBool>,
    /// The program and the window the person is in.
    pub(super) theirs: (u32, Option<u64>),
}

impl Drop for Pass {
    fn drop(&mut self) {
        self.ends.store(true, Ordering::Relaxed);
    }
}

/// Whether a key is one of the system's own, to go to another program or
/// desktop: that stays as it is.
fn systems(key: i64, flags: u64) -> bool {
    let (ctrl, cmd) = (flags & 0x4_0000 != 0, flags & 0x10_0000 != 0);
    cmd && matches!(key, 48..=50 | 53) || ctrl && matches!(key, 123..=126)
}

extern "C" fn heard(_: Ptr, kind: u32, e: Ptr, with: *mut c_void) -> Ptr {
    let way = unsafe { &*(with as *const Way) };
    // Whoever answers late is left out by the system, until it asks again.
    if kind >= 0xFFFF_FFFE {
        let tap = way.tap.load(Ordering::Relaxed);
        if !tap.is_null() {
            unsafe { CGEventTapEnable(tap, true) };
        }
        return e;
    }
    unsafe {
        if e.is_null() || CGEventGetIntegerValueField(e, MARK) == way.mark {
            return e;
        }
        if matches!(kind, 1 | 3) {
            way.clicked.store(true, Ordering::Relaxed);
        }
        if way.clicked.load(Ordering::Relaxed) || systems(CGEventGetIntegerValueField(e, 9), CGEventGetFlags(e)) {
            return e;
        }
        CGEventPostToPid(way.to, e);
    }
    way.passed.fetch_add(1, Ordering::Relaxed);
    std::ptr::null()
}

impl Pass {
    /// From now on, for keys to the program `to`. None: macOS does not let us.
    pub(super) fn start(to: u32, window: Option<u64>, mark: i64) -> Option<Pass> {
        let ends = Arc::new(AtomicBool::new(false));
        let (stop, (tell, told)) = (ends.clone(), channel());
        std::thread::spawn(move || {
            let way = Box::new(Way { to: to as i32, mark, tap: Default::default(), passed: AtomicI32::new(0), clicked: AtomicBool::new(false) });
            // Before every other one that listens in this session; keys that
            // go down and up, Shift and its like, and clicks.
            let tap = Cf::own(unsafe { CGEventTapCreate(1, 0, 0, 1 << 1 | 1 << 3 | 1 << 10 | 1 << 11 | 1 << 12, heard, &*way as *const Way as *mut c_void) });
            let source = tap.as_ref().and_then(|t| Cf::own(unsafe { CFMachPortCreateRunLoopSource(std::ptr::null(), t.0, 0) }));
            let (Some(tap), Some(source)) = (tap, source) else {
                let _ = tell.send(false);
                return;
            };
            way.tap.store(tap.0 as *mut c_void, Ordering::Relaxed);
            unsafe {
                CFRunLoopAddSource(CFRunLoopGetCurrent(), source.0, kCFRunLoopDefaultMode);
                CGEventTapEnable(tap.0, true);
                // Nobody waits for it any more: then it ends at once.
                let mut over = tell.send(true).is_err().then(Instant::now);
                while over.is_none_or(|o| o.elapsed() < FADES) {
                    CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.02, 0);
                    if over.is_none() && stop.load(Ordering::Relaxed) {
                        over = Some(Instant::now());
                    }
                }
                CGEventTapEnable(tap.0, false);
                // What came in the last moment.
                while CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.0, 1) == 4 {}
                CFMachPortInvalidate(tap.0);
            }
            if std::env::var_os("MECCHA_DESK_TEST").is_some() {
                println!("PASSED on to the person's window while a list was open: {} keys up and down", way.passed.load(Ordering::Relaxed));
            }
        });
        told.recv_timeout(Duration::from_millis(500)).is_ok_and(|yes| yes).then_some(Pass { ends, theirs: (to, window) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_systems_own_keys_stay_with_the_system() {
        let (cmd, ctrl) = (0x10_0000, 0x4_0000);
        // Tab, the arrow to the left.
        assert!(systems(48, cmd) && systems(123, ctrl));
        assert!(!systems(48, 0) && !systems(123, 0) && !systems(0, 0) && !systems(8, cmd));
    }
}
