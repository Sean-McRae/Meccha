//! A camera on macOS, read with the system's own AVFoundation. It asks the
//! person itself before a program sees their camera for the first time.

use super::{fitting, Frames, Gives};
use image::RgbImage;
use std::ffi::{c_char, c_void, CString};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

type Ptr = *const c_void;

/// What stands before a function for Objective-C that is no method.
#[repr(C)]
struct Block {
    isa: Ptr,
    flags: i32,
    reserved: i32,
    call: unsafe extern "C" fn(Ptr, u8),
    about: *const [usize; 2],
}

#[link(name = "AVFoundation", kind = "framework")]
extern "C" {
    static AVMediaTypeVideo: Ptr;
    static AVCaptureSessionPreset640x480: Ptr;
}

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    fn CMSampleBufferGetImageBuffer(sample: Ptr) -> Ptr;
}

#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: Ptr;
    fn CVPixelBufferLockBaseAddress(buffer: Ptr, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(buffer: Ptr, flags: u64) -> i32;
    fn CVPixelBufferGetBaseAddress(buffer: Ptr) -> *const u8;
    fn CVPixelBufferGetBytesPerRow(buffer: Ptr) -> usize;
    fn CVPixelBufferGetWidth(buffer: Ptr) -> usize;
    fn CVPixelBufferGetHeight(buffer: Ptr) -> usize;
    fn CVPixelBufferGetPixelFormatType(buffer: Ptr) -> u32;
}

#[link(name = "Foundation", kind = "framework")]
extern "C" {}

#[link(name = "objc")]
extern "C" {
    static _NSConcreteGlobalBlock: c_void;
    fn objc_getClass(name: *const c_char) -> Ptr;
    fn sel_registerName(name: *const c_char) -> Ptr;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    fn objc_allocateClassPair(parent: Ptr, name: *const c_char, extra: usize) -> Ptr;
    fn objc_registerClassPair(class: Ptr);
    fn class_addMethod(class: Ptr, name: Ptr, call: Ptr, types: *const c_char) -> u8;
    fn class_createInstance(class: Ptr, extra: usize) -> Ptr;
    fn object_getIndexedIvars(object: Ptr) -> *mut c_void;
}

extern "C" {
    fn dispatch_queue_create(name: *const c_char, attributes: Ptr) -> Ptr;
    fn dispatch_sync_f(queue: Ptr, with: *mut c_void, call: extern "C" fn(*mut c_void));
    fn dispatch_release(queue: Ptr);
}

/// Blue, green, red and one byte more for each point.
const BGRA: u32 = u32::from_be_bytes(*b"BGRA");

/// Sends a message of this shape.
macro_rules! send {
    ($to:expr, $what:literal $(, $with:expr => $kind:ty)*; $gives:ty) => {
        std::mem::transmute::<unsafe extern "C" fn(), unsafe extern "C" fn(Ptr, Ptr $(, $kind)*) -> $gives>(objc_msgSend)($to, sel_registerName(concat!($what, "\0").as_ptr().cast()) $(, $with)*)
    };
}

macro_rules! class {
    ($name:literal) => {
        objc_getClass(concat!($name, "\0").as_ptr().cast())
    };
}

/// What is made while this lives is given back with it.
struct Pool(*mut c_void);

impl Pool {
    fn new() -> Pool {
        // SAFETY: popped once, on this thread.
        Pool(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        // SAFETY: see above.
        unsafe { objc_autoreleasePoolPop(self.0) };
    }
}

/// An object that is ours.
struct Own(Ptr);

impl Drop for Own {
    fn drop(&mut self) {
        // SAFETY: counted once for this.
        unsafe { send!(self.0, "release"; ()) };
    }
}

/// 0: the person was not asked yet, 1 and 2: no, 3: yes.
fn allowed() -> isize {
    // SAFETY: a question that shows and opens nothing.
    unsafe { send!(class!("AVCaptureDevice"), "authorizationStatusForMediaType:", AVMediaTypeVideo => Ptr; isize) }
}

static ANSWER: AtomicI32 = AtomicI32::new(-1);

/// Has macOS ask the person, and waits for them. True: they said yes. The
/// system ends a process that asks where the program around it does not say
/// what it wants the camera for: call this in one that may end.
pub(super) fn asks() -> bool {
    unsafe extern "C" fn answered(_: Ptr, yes: u8) {
        ANSWER.store(i32::from(yes != 0), Ordering::SeqCst);
    }
    static ABOUT: [usize; 2] = [0, size_of::<Block>()];
    const GLOBAL: i32 = 1 << 28;
    if allowed() != 0 {
        return allowed() == 3;
    }
    // SAFETY: a block without anything of its own, which lives for ever.
    unsafe {
        let block: &'static Block = Box::leak(Box::new(Block { isa: std::ptr::addr_of!(_NSConcreteGlobalBlock), flags: GLOBAL, reserved: 0, call: answered, about: &ABOUT }));
        send!(class!("AVCaptureDevice"), "requestAccessForMediaType:completionHandler:", AVMediaTypeVideo => Ptr, std::ptr::from_ref(block).cast::<c_void>() => Ptr; ());
    }
    while ANSWER.load(Ordering::SeqCst) < 0 {
        std::thread::sleep(Duration::from_millis(50));
    }
    ANSWER.load(Ordering::SeqCst) == 1
}

const REFUSED: &str = "macOS does not let this program use it. The person allows it in System Settings, under Privacy & Security, Camera";

/// Sees to it that the person has allowed it.
fn allows(stop: &AtomicBool) -> Result<(), String> {
    match allowed() {
        3 => return Ok(()),
        0 => {}
        _ => return Err(REFUSED.into()),
    }
    let asks = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).arg(super::ASKS).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn());
    let mut asks = asks.map_err(|e| format!("macOS could not be asked for it: {e}"))?;
    loop {
        match asks.try_wait() {
            Ok(Some(done)) if done.success() => return Ok(()),
            Ok(Some(done)) if done.code().is_some() => return Err(REFUSED.into()),
            Ok(Some(_)) | Err(_) => return Err("macOS lets no program use it that does not say what for, and the one Meccha runs in does not say it. In Meccha's own app or in Terminal it works".into()),
            Ok(None) if stop.load(Ordering::SeqCst) => {
                let _ = asks.kill();
                let _ = asks.wait();
                return Err(String::new());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Copies a picture out of the system's memory.
///
/// SAFETY of the caller: `buffer` is a picture that lives.
unsafe fn picture(buffer: Ptr) -> Option<RgbImage> {
    const ONLY_READ: u64 = 1;
    unsafe {
        if buffer.is_null() || CVPixelBufferGetPixelFormatType(buffer) != BGRA || CVPixelBufferLockBaseAddress(buffer, ONLY_READ) != 0 {
            return None;
        }
        let (start, row, w, h) = (CVPixelBufferGetBaseAddress(buffer), CVPixelBufferGetBytesPerRow(buffer), CVPixelBufferGetWidth(buffer), CVPixelBufferGetHeight(buffer));
        let image = (!start.is_null() && w > 0 && h > 0 && row >= w * 4).then(|| {
            let mut out = Vec::with_capacity(w * h * 3);
            for y in 0..h {
                out.extend(std::slice::from_raw_parts(start.add(y * row), w * 4).chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]));
            }
            RgbImage::from_raw(w as u32, h as u32, out)
        });
        CVPixelBufferUnlockBaseAddress(buffer, ONLY_READ);
        image.flatten().map(fitting)
    }
}

/// Called by the system for each picture, one after the other.
unsafe extern "C" fn comes(this: Ptr, _: Ptr, _: Ptr, sample: Ptr, _: Ptr) {
    let at = Instant::now();
    // SAFETY: `takes` has put it there, and it outlives the last call.
    let image = unsafe { picture(CMSampleBufferGetImageBuffer(sample)) };
    if let Some(image) = image {
        let give = unsafe { *object_getIndexedIvars(this).cast::<*const Gives>() };
        if !give.is_null() {
            unsafe { &*give }.give(at, image);
        }
    }
}

/// An object that gets the pictures and hands them to `give`.
fn takes(give: &Gives) -> Own {
    static CLASS: OnceLock<usize> = OnceLock::new();
    // SAFETY: the class is made once, with one method of the shape its
    // protocol has; the object has room for one address.
    unsafe {
        let class = *CLASS.get_or_init(|| {
            let class = objc_allocateClassPair(class!("NSObject"), c"MecchaTakesPictures".as_ptr(), 0);
            class_addMethod(class, sel_registerName(c"captureOutput:didOutputSampleBuffer:fromConnection:".as_ptr()), comes as *const c_void, c"v@:@^v@".as_ptr());
            objc_registerClassPair(class);
            class as usize
        });
        let object = class_createInstance(class as Ptr, size_of::<*const Gives>());
        object_getIndexedIvars(object).cast::<*const Gives>().write(give);
        Own(object)
    }
}

pub(super) fn open() -> Result<Frames, String> {
    Frames::start(|give, stop| {
        allows(stop)?;
        if stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        reads(give, stop)
    })
}

/// SAFETY of the caller: `error` is null or an NSError.
unsafe fn said(error: Ptr) -> String {
    unsafe {
        let text: Ptr = if error.is_null() { error } else { send!(error, "localizedDescription"; Ptr) };
        let bytes: *const c_char = if text.is_null() { std::ptr::null() } else { send!(text, "UTF8String"; *const c_char) };
        if bytes.is_null() { "the system does not say why".into() } else { std::ffi::CStr::from_ptr(bytes).to_string_lossy().trim_end_matches('.').to_string() }
    }
}

extern "C" fn nothing(_: *mut c_void) {}

fn reads(give: &Gives, stop: &AtomicBool) -> Result<(), String> {
    let _pool = Pool::new();
    // SAFETY: messages of the shapes these classes have. Everything made here
    // is given back below, after the last picture.
    unsafe {
        let device: Ptr = send!(class!("AVCaptureDevice"), "defaultDeviceWithMediaType:", AVMediaTypeVideo => Ptr; Ptr);
        if device.is_null() {
            return Err("no camera is connected".into());
        }
        let mut error: Ptr = std::ptr::null();
        let input: Ptr = send!(class!("AVCaptureDeviceInput"), "deviceInputWithDevice:error:", device => Ptr, &mut error => *mut Ptr; Ptr);
        if input.is_null() {
            return Err(said(error));
        }
        let session = Own(send!(class!("AVCaptureSession"), "new"; Ptr));
        let output = Own(send!(class!("AVCaptureVideoDataOutput"), "new"; Ptr));
        let can = send!(session.0, "canAddInput:", input => Ptr; u8) != 0 && send!(session.0, "canAddOutput:", output.0 => Ptr; u8) != 0;
        if !can {
            return Err("another program is using it".into());
        }
        send!(session.0, "addInput:", input => Ptr; ());
        if send!(session.0, "canSetSessionPreset:", AVCaptureSessionPreset640x480 => Ptr; u8) != 0 {
            send!(session.0, "setSessionPreset:", AVCaptureSessionPreset640x480 => Ptr; ());
        }
        let form: Ptr = send!(class!("NSNumber"), "numberWithUnsignedInt:", BGRA => u32; Ptr);
        let settings: Ptr = send!(class!("NSDictionary"), "dictionaryWithObject:forKey:", form => Ptr, kCVPixelBufferPixelFormatTypeKey => Ptr; Ptr);
        send!(output.0, "setVideoSettings:", settings => Ptr; ());
        send!(output.0, "setAlwaysDiscardsLateVideoFrames:", 1 => u8; ());
        let takes = takes(give);
        let name = CString::new("meccha camera").unwrap_or_default();
        let queue = dispatch_queue_create(name.as_ptr(), std::ptr::null());
        send!(output.0, "setSampleBufferDelegate:queue:", takes.0 => Ptr, queue => Ptr; ());
        send!(session.0, "addOutput:", output.0 => Ptr; ());
        send!(session.0, "startRunning"; ());
        let mut done = Ok(());
        while !stop.load(Ordering::SeqCst) {
            if send!(device, "isConnected"; u8) == 0 {
                done = Err("it was unplugged".into());
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        send!(session.0, "stopRunning"; ());
        send!(output.0, "setSampleBufferDelegate:queue:", std::ptr::null() => Ptr, std::ptr::null() => Ptr; ());
        // The last picture may still be on its way through.
        dispatch_sync_f(queue, std::ptr::null_mut(), nothing);
        dispatch_release(queue);
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::sync_channel;

    #[link(name = "CoreVideo", kind = "framework")]
    extern "C" {
        fn CVPixelBufferCreate(from: Ptr, w: usize, h: usize, form: u32, about: Ptr, out: *mut Ptr) -> i32;
    }

    #[link(name = "CoreMedia", kind = "framework")]
    extern "C" {
        fn CMVideoFormatDescriptionCreateForImageBuffer(from: Ptr, buffer: Ptr, out: *mut Ptr) -> i32;
        fn CMSampleBufferCreateReadyWithImageBuffer(from: Ptr, buffer: Ptr, form: Ptr, times: *const [Time; 3], out: *mut Ptr) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(p: Ptr);
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Time {
        value: i64,
        scale: i32,
        flags: u32,
        epoch: i64,
    }

    /// The way of a picture from the system's call to the program, with one
    /// that is made by hand: no test opens a camera.
    #[test]
    fn a_picture_the_system_hands_over_arrives_as_it_is() {
        let (give, got) = sync_channel(4);
        let give = Gives(give);
        // SAFETY: made, used and given back here.
        unsafe {
            let mut buffer: Ptr = std::ptr::null();
            assert_eq!(CVPixelBufferCreate(std::ptr::null(), 64, 48, BGRA, std::ptr::null(), &mut buffer), 0);
            assert_eq!(CVPixelBufferLockBaseAddress(buffer, 0), 0);
            let (start, row) = (CVPixelBufferGetBaseAddress(buffer).cast_mut(), CVPixelBufferGetBytesPerRow(buffer));
            for y in 0..48 {
                for x in 0..64 {
                    // Red above, green below, blue at the left edge.
                    let ink: [u8; 4] = if x < 8 { [220, 0, 0, 255] } else if y < 24 { [0, 0, 220, 255] } else { [0, 200, 0, 255] };
                    std::ptr::copy_nonoverlapping(ink.as_ptr(), start.add(y * row + x * 4), 4);
                }
            }
            CVPixelBufferUnlockBaseAddress(buffer, 0);
            let (mut form, mut sample): (Ptr, Ptr) = (std::ptr::null(), std::ptr::null());
            assert_eq!(CMVideoFormatDescriptionCreateForImageBuffer(std::ptr::null(), buffer, &mut form), 0);
            let at = Time { value: 0, scale: 30, flags: 1, epoch: 0 };
            assert_eq!(CMSampleBufferCreateReadyWithImageBuffer(std::ptr::null(), buffer, form, &[at; 3], &mut sample), 0);
            let takes = takes(&give);
            let none: Ptr = std::ptr::null();
            send!(takes.0, "captureOutput:didOutputSampleBuffer:fromConnection:", none => Ptr, sample => Ptr, none => Ptr; ());
            [sample, form, buffer].into_iter().for_each(|p| CFRelease(p));
        }
        let (_, image) = got.try_recv().expect("the picture");
        assert_eq!(image.dimensions(), (64, 48));
        assert_eq!([image.get_pixel(2, 30).0, image.get_pixel(40, 5).0, image.get_pixel(40, 40).0], [[0, 0, 220], [220, 0, 0], [0, 200, 0]]);
    }

    /// Asks and opens nothing.
    #[test]
    fn whether_it_is_allowed_is_known_without_asking() {
        println!("allowed: {}", allowed());
        assert!((0..=3).contains(&allowed()));
        assert!(!unsafe { class!("AVCaptureSession") }.is_null() && !unsafe { class!("AVCaptureVideoDataOutput") }.is_null());
    }
}
