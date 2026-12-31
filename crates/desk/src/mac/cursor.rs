//! Meccha's own pointer on the screen: a small window that lets every click
//! through, never has the keyboard, is in no picture, and lies right over the
//! window worked in, so that whatever covers that covers it too.
//!
//! macOS lets only a program's first thread draw, and Meccha's has other
//! things to do: a second Meccha is the pointer, for as long as it is told
//! where to be.

use super::*;
use crate::sprite;
use std::io::{BufRead, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{channel, TryRecvError};

/// How the second one is started.
pub const FLAG: &str = "--desk-pointer";
/// Its window's name, by which every Meccha leaves it out.
pub(super) const NAME: &str = "Meccha's pointer";

const GLIDE: Duration = Duration::from_millis(220);

pub(super) struct Cursor {
    child: Child,
    to: ChildStdin,
}

impl Drop for Cursor {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Cursor {
    pub(super) fn start() -> Option<Cursor> {
        // Another program that carries this crate has no such mode.
        let program = std::env::var_os("MECCHA_DESK_POINTER").map(std::path::PathBuf::from).or_else(|| std::env::current_exe().ok().filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("meccha") && !n.to_string_lossy().contains('-'))))?;
        let mut child = Command::new(program).arg(FLAG).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok()?;
        let to = child.stdin.take()?;
        Some(Cursor { child, to })
    }

    pub(super) fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Whether it still lives.
    pub(super) fn go(&mut self, at: Option<(i32, i32)>, window: u64) -> bool {
        let line = at.map_or("away\n".to_string(), |(x, y)| format!("{x} {y} {window}\n"));
        self.to.write_all(line.as_bytes()).and_then(|()| self.to.flush()).is_ok()
    }
}

/// Where a pointer of Meccha's is on the screen now.
pub fn seen() -> Option<Rect> {
    let all = Cf::own(unsafe { CGWindowListCopyWindowInfo(1, 0) })?;
    all.list().iter().filter(|d| d.at("kCGWindowName").and_then(|v| v.text()).as_deref() == Some(NAME)).find_map(|d| {
        let (b, mut r) = (d.at("kCGWindowBounds")?, Place::default());
        unsafe { CGRectMakeWithDictionaryRepresentation(b.0, &mut r) }.then(|| rect(r.at, r.size))
    })
}

unsafe fn class(name: &std::ffi::CStr) -> Ptr {
    objc_getClass(name.as_ptr())
}

/// Send a message, with what it takes and gives named by its type.
macro_rules! say {
    ($to:expr, $name:literal $(, $arg:expr => $kind:ty)* => $out:ty) => {{
        let f: unsafe extern "C" fn(Ptr, Ptr $(, $kind)*) -> $out = std::mem::transmute(objc_msgSend as *const c_void);
        f($to, sel_registerName($name.as_ptr()) $(, $arg)*)
    }};
}

/// The pointer with this much of the fox, as a picture that AppKit reads.
fn png(sprite: &sprite::Sprite, fox: f64) -> Option<Vec<u8>> {
    let (size, mut bits) = (sprite.size, sprite.with(fox));
    for p in bits.chunks_exact_mut(4) {
        let a = p[3] as u32;
        let full = |v: u8| if a == 0 { 0 } else { (v as u32 * 255 / a).min(255) as u8 };
        (p[0], p[1], p[2]) = (full(p[2]), full(p[1]), full(p[0]));
    }
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, size as u32, size as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().ok()?;
    w.write_image_data(&bits).ok()?;
    drop(w);
    Some(out)
}

/// Be the pointer until nobody says anything more.
pub fn run() {
    let (tx, rx) = channel::<Option<(f64, f64, isize)>>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            let mut n = line.split(' ').map(|n| n.parse::<f64>());
            let at = match (n.next(), n.next(), n.next()) {
                (Some(Ok(x)), Some(Ok(y)), Some(Ok(w))) => Some((x, y, w as isize)),
                _ => None,
            };
            if tx.send(at).is_err() {
                break;
            }
        }
    });
    unsafe {
        libc::dlopen(c"/System/Library/Frameworks/AppKit.framework/AppKit".as_ptr(), libc::RTLD_LAZY);
        // For good: this process ends with it.
        objc_autoreleasePoolPush();
        let app = say!(class(c"NSApplication"), c"sharedApplication" => Ptr);
        if app.is_null() {
            return;
        }
        // No sign in the Dock, and never in front.
        say!(app, c"setActivationPolicy:", 1 => isize => bool);
        say!(app, c"finishLaunching" => ());
        let scale = sprite::larger();
        let whole = Point { x: sprite::SIZE * scale, y: sprite::SIZE * scale };
        // Twice as fine, for screens that show it.
        let sprite = sprite::Sprite::new(2.0);
        let image = |fox: f64| -> Option<Ptr> {
            let png = png(&sprite, fox)?;
            let data = say!(class(c"NSData"), c"dataWithBytes:length:", png.as_ptr() as Ptr => Ptr, png.len() => usize => Ptr);
            let image = say!(say!(class(c"NSImage"), c"alloc" => Ptr), c"initWithData:", data => Ptr => Ptr);
            say!(image, c"setSize:", whole => Point => ());
            Some(say!(image, c"autorelease" => Ptr))
        };
        // How much of the fox is shown, and since when the pointer is still.
        let (mut fox, mut rest) = (1.0, Instant::now());
        let Some(first) = image(fox) else { return };
        let window = say!(class(c"NSWindow"), c"alloc" => Ptr);
        let window = say!(window, c"initWithContentRect:styleMask:backing:defer:", Place { at: Point::default(), size: whole } => Place, 0 => usize, 2 => usize, false => bool => Ptr);
        let view = say!(class(c"NSImageView"), c"imageViewWithImage:", first => Ptr => Ptr);
        let title = Cf::string(NAME);
        say!(window, c"setTitle:", title.0 => Ptr => ());
        say!(window, c"setReleasedWhenClosed:", false => bool => ());
        say!(window, c"setOpaque:", false => bool => ());
        say!(window, c"setHasShadow:", false => bool => ());
        say!(window, c"setIgnoresMouseEvents:", true => bool => ());
        say!(window, c"setBackgroundColor:", say!(class(c"NSColor"), c"clearColor" => Ptr) => Ptr => ());
        // In nobody's pictures, on every space, not among the windows one
        // goes through.
        if !sprite::filmed() {
            say!(window, c"setSharingType:", 0 => usize => ());
        }
        say!(window, c"setCollectionBehavior:", 1usize | 1 << 4 | 1 << 6 | 1 << 8 => usize => ());
        say!(window, c"setContentView:", view => Ptr => ());
        let calm = say!(say!(class(c"NSWorkspace"), c"sharedWorkspace" => Ptr), c"accessibilityDisplayShouldReduceMotion" => bool);
        let mode = Cf::string("kCFRunLoopDefaultMode");
        // Where it is, where it began, where it goes and since when.
        let mut at: Option<(f64, f64)> = None;
        let mut way: Option<((f64, f64), (f64, f64), Instant, isize)> = None;
        loop {
            let pool = objc_autoreleasePoolPush();
            let until = say!(class(c"NSDate"), c"dateWithTimeIntervalSinceNow:", if way.is_some() { 0.012 } else if fox > 0.0 { 0.025 } else { 0.05 } => f64 => Ptr);
            let event = say!(app, c"nextEventMatchingMask:untilDate:inMode:dequeue:", usize::MAX => usize, until => Ptr, mode.0 => Ptr, true => bool => Ptr);
            if !event.is_null() {
                say!(app, c"sendEvent:", event => Ptr => ());
            }
            loop {
                match rx.try_recv() {
                    Err(TryRecvError::Disconnected) => return,
                    Err(TryRecvError::Empty) => break,
                    Ok(None) => {
                        (at, way) = (None, None);
                        say!(window, c"orderOut:", std::ptr::null() => Ptr => ());
                    }
                    Ok(Some((x, y, over))) => {
                        let began = if calm { Instant::now().checked_sub(GLIDE).unwrap_or_else(Instant::now) } else { Instant::now() };
                        if at != Some((x, y)) {
                            rest = began + GLIDE;
                        }
                        way = Some((at.unwrap_or((x, y)), (x, y), began, over));
                    }
                }
            }
            let much = sprite::fox(rest.elapsed(), calm);
            if much != fox {
                if let Some(image) = image(much) {
                    say!(view, c"setImage:", image => Ptr => ());
                }
                fox = much;
            }
            if let Some((from, to, began, over)) = way {
                let t = (began.elapsed().as_secs_f64() / GLIDE.as_secs_f64()).min(1.0);
                // Quick at first, then slowly to a stop.
                let k = 1.0 - (1.0 - t).powi(3);
                let now = (from.0 + (to.0 - from.0) * k, from.1 + (to.1 - from.1) * k);
                at = Some(now);
                // AppKit counts from the bottom of the main screen.
                let high = CGDisplayBounds(CGMainDisplayID()).size.y;
                let corner = Point { x: now.0 - sprite::TIP * scale, y: high - (now.1 - sprite::TIP * scale) - whole.y };
                say!(window, c"setFrameOrigin:", corner => Point => ());
                // Right over the window worked in, under whatever covers it.
                say!(window, c"orderWindow:relativeTo:", 1 => isize, over => isize => ());
                if t >= 1.0 {
                    way = None;
                }
            }
            objc_autoreleasePoolPop(pool);
        }
    }
}
