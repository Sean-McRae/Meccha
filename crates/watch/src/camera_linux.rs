//! A camera on Linux, read from the system itself (Video4Linux): pictures
//! come in memory that is shared with the driver.

use super::{fitting, unfit, Frames, Gives};
use image::RgbImage;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

const CAPTURE: u32 = 1;
const SHARED: u32 = 1;
const YUYV: u32 = u32::from_le_bytes(*b"YUYV");
const MJPG: u32 = u32::from_le_bytes(*b"MJPG");
const JPEG: u32 = u32::from_le_bytes(*b"JPEG");

// The structs below are laid out as `linux/videodev2.h` has them, with what
// nobody here asks for.

/// What is asked of the driver, by its number there.
const ABOUT: u64 = 0x8068_5600;
const FORM: u64 = 0xC0D0_5605;
const BUFFERS: u64 = 0xC014_5608;
const BUFFER: u64 = 0xC058_5609;
const GIVE: u64 = 0xC058_560F;
const TAKE: u64 = 0xC058_5611;
const ON: u64 = 0x4004_5612;
const OFF: u64 = 0x4004_5613;
const RATE: u64 = 0xC0CC_5616;

#[repr(C)]
#[allow(dead_code)]
struct About {
    driver: [u8; 16],
    card: [u8; 32],
    bus: [u8; 32],
    version: u32,
    all: u32,
    this: u32,
    rest: [u32; 3],
}

#[repr(C, align(8))]
#[allow(dead_code)]
struct Form {
    kind: u32,
    pad: u32,
    w: u32,
    h: u32,
    packed: u32,
    field: u32,
    row: u32,
    size: u32,
    rest: [u32; 44],
}

#[repr(C)]
#[allow(dead_code)]
struct Buffers {
    count: u32,
    kind: u32,
    memory: u32,
    rest: [u32; 2],
}

#[repr(C)]
#[allow(dead_code)]
struct Buffer {
    index: u32,
    kind: u32,
    used: u32,
    flags: u32,
    field: u32,
    pad: u32,
    time: [i64; 2],
    code: [u32; 4],
    sequence: u32,
    memory: u32,
    offset: u64,
    length: u32,
    rest: [u32; 3],
}

#[repr(C)]
#[allow(dead_code)]
struct Rate {
    kind: u32,
    can: u32,
    mode: u32,
    /// Seconds for one picture, as a fraction.
    each: [u32; 2],
    rest: [u32; 46],
}

const _: () = assert!(size_of::<About>() == 104 && size_of::<Form>() == 208 && size_of::<Buffers>() == 20 && size_of::<Buffer>() == 88 && size_of::<Rate>() == 204);

/// SAFETY of the caller: `T` is what the driver expects for `what`.
unsafe fn asks<T>(device: &File, what: u64, with: &mut T) -> std::io::Result<()> {
    loop {
        // SAFETY: `with` lives through the call.
        if unsafe { libc::ioctl(device.as_raw_fd(), what as _, std::ptr::from_mut(with)) } >= 0 {
            return Ok(());
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

fn why(e: std::io::Error) -> String {
    match e.raw_os_error() {
        Some(libc::EACCES | libc::EPERM) => "this user may not use it: on most systems the group \"video\" may".into(),
        Some(libc::EBUSY) => "another program is using it".into(),
        Some(libc::ENODEV | libc::ENXIO) => "it was unplugged".into(),
        _ => format!("the system says: {e}"),
    }
}

/// The first device that gives pictures. A camera has further ones for other
/// things.
fn camera() -> Result<File, String> {
    let mut last = "no camera is connected".to_string();
    for n in 0..64 {
        let device = match File::options().read(true).write(true).open(format!("/dev/video{n}")) {
            Ok(device) => device,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                last = why(e);
                continue;
            }
        };
        // SAFETY: plain numbers, for which zero is a value.
        let mut about: About = unsafe { std::mem::zeroed() };
        // SAFETY: `About` is what this asks for.
        if unsafe { asks(&device, ABOUT, &mut about) }.is_err() {
            continue;
        }
        const OF_DEVICE: u32 = 0x8000_0000;
        const STREAMS: u32 = 0x0400_0000;
        let can = if about.all & OF_DEVICE != 0 { about.this } else { about.all };
        if can & CAPTURE != 0 && can & STREAMS != 0 {
            return Ok(device);
        }
    }
    Err(last)
}

fn form(w: u32, h: u32, packed: u32) -> Form {
    Form { kind: CAPTURE, pad: 0, w, h, packed, field: 0, row: 0, size: 0, rest: [0; 44] }
}

/// Has the camera give pictures of a form that is known here.
fn settles(device: &File) -> Result<Form, String> {
    let mut found: Vec<Form> = Vec::new();
    let mut last = "it gives its pictures in a form that is not known here".to_string();
    for packed in [YUYV, MJPG, JPEG] {
        let mut one = form(super::WIDE, 480, packed);
        // SAFETY: `Form` is what this asks for. The driver writes what it
        // will do.
        match unsafe { asks(device, FORM, &mut one) } {
            Ok(()) if one.packed == packed => found.push(one),
            Ok(()) => {}
            Err(e) => last = why(e),
        }
    }
    let mut best = found.into_iter().min_by_key(|f| unfit(f.w, f.h, 30)).ok_or(last)?;
    // SAFETY: as above; then how often, which not every camera can change.
    unsafe {
        asks(device, FORM, &mut best).map_err(why)?;
        let _ = asks(device, RATE, &mut Rate { kind: CAPTURE, can: 0, mode: 0, each: [1, 30], rest: [0; 46] });
    }
    Ok(best)
}

/// Memory shared with the driver.
struct Shared {
    start: *mut libc::c_void,
    length: usize,
}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: mapped once, and given back once.
        unsafe { libc::munmap(self.start, self.length) };
    }
}

struct Running<'a>(&'a File);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        // SAFETY: a number is what this asks for.
        let _ = unsafe { asks(self.0, OFF, &mut (CAPTURE as i32)) };
    }
}

fn empty(index: u32) -> Buffer {
    Buffer { index, kind: CAPTURE, used: 0, flags: 0, field: 0, pad: 0, time: [0; 2], code: [0; 4], sequence: 0, memory: SHARED, offset: 0, length: 0, rest: [0; 3] }
}

pub(super) fn open() -> Result<Frames, String> {
    Frames::start(|give, stop| {
        let device = camera()?;
        reads(&device, give, stop)
    })
}

fn reads(device: &File, give: &Gives, stop: &AtomicBool) -> Result<(), String> {
    let form = settles(device)?;
    let mut wanted = Buffers { count: 4, kind: CAPTURE, memory: SHARED, rest: [0; 2] };
    // SAFETY: each struct is what its question asks for; the memory is mapped
    // as the driver says, and only read while it is ours.
    unsafe {
        asks(device, BUFFERS, &mut wanted).map_err(why)?;
        let mut shared = Vec::new();
        for index in 0..wanted.count {
            let mut one = empty(index);
            asks(device, BUFFER, &mut one).map_err(why)?;
            // The offset is the lower half of its field.
            let start = libc::mmap(std::ptr::null_mut(), one.length as usize, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, device.as_raw_fd(), (one.offset as u32).into());
            if start == libc::MAP_FAILED {
                return Err(why(std::io::Error::last_os_error()));
            }
            shared.push(Shared { start, length: one.length as usize });
            asks(device, GIVE, &mut empty(index)).map_err(why)?;
        }
        asks(device, ON, &mut (CAPTURE as i32)).map_err(why)?;
        let _running = Running(device);
        while !stop.load(Ordering::SeqCst) {
            let mut ready = libc::pollfd { fd: device.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            if libc::poll(&mut ready, 1, 100) <= 0 {
                continue;
            }
            let mut one = empty(0);
            match asks(device, TAKE, &mut one) {
                Ok(()) => {}
                Err(e) if e.raw_os_error() == Some(libc::EAGAIN) => continue,
                Err(e) => return Err(why(e)),
            }
            let at = Instant::now();
            let image = shared.get(one.index as usize).and_then(|s| {
                let used = if one.used == 0 { s.length } else { (one.used as usize).min(s.length) };
                picture(&form, std::slice::from_raw_parts(s.start.cast::<u8>().cast_const(), used))
            });
            // One that came broken is left out: the next is there soon.
            if image.is_some_and(|image| !give.give(at, image)) {
                break;
            }
            asks(device, GIVE, &mut empty(one.index)).map_err(why)?;
        }
    }
    Ok(())
}

fn picture(form: &Form, bytes: &[u8]) -> Option<RgbImage> {
    if form.packed != YUYV {
        return image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg).ok().map(|i| fitting(i.to_rgb8()));
    }
    let (w, h) = (form.w as usize & !1, form.h as usize);
    let row = (form.row as usize).max(w * 2);
    if w == 0 || h == 0 || bytes.len() < row * (h - 1) + w * 2 {
        return None;
    }
    let mut out = Vec::with_capacity(w * h * 3);
    for line in bytes.chunks(row).take(h) {
        // Two points share their color.
        for p in line[..w * 2].chunks_exact(4) {
            let (u, v) = (i32::from(p[1]) - 128, i32::from(p[3]) - 128);
            for y in [p[0], p[2]] {
                let y = 298 * (i32::from(y) - 16);
                out.extend([(y + 409 * v + 128) >> 8, (y - 100 * u - 208 * v + 128) >> 8, (y + 516 * u + 128) >> 8].map(|c| c.clamp(0, 255) as u8));
            }
        }
    }
    RgbImage::from_raw(w as u32, h as u32, out).map(fitting)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::{Look, Views};

    #[test]
    fn two_points_that_share_a_color_become_two() {
        let mut form = form(4, 2, YUYV);
        form.row = 10;
        // Red and white above, blue and black below; two bytes of nothing
        // after each row.
        let bytes = [[82, 90, 82, 240, 235, 128, 235, 128, 9, 9], [41, 240, 41, 110, 16, 128, 16, 128, 9, 9]].concat();
        let image = picture(&form, &bytes).unwrap();
        let near = |x, y, ink: [u8; 3]| image.get_pixel(x, y).0.iter().zip(ink).all(|(a, b)| a.abs_diff(b) < 4);
        assert!(near(0, 0, [255, 0, 0]) && near(1, 0, [255, 0, 0]) && near(2, 0, [255; 3]) && near(0, 1, [0, 0, 255]) && near(3, 1, [0; 3]), "{image:?}");
        assert!(picture(&form, &bytes[..12]).is_none());
    }

    /// On a machine with a made-up camera only: the test says so itself.
    #[test]
    fn a_made_up_camera_gives_its_pictures() {
        if std::env::var_os("MECCHA_MADE_UP_CAMERA").is_none() {
            return;
        }
        let began = Instant::now();
        let mut camera = open().unwrap();
        let mut seen = Vec::new();
        while seen.len() < 20 && began.elapsed().as_secs() < 20 {
            match camera.next() {
                Look::New(at, image) => {
                    if seen.is_empty() {
                        println!("the first picture came after {:?}", began.elapsed());
                    }
                    let (w, h) = image.dimensions();
                    // Red above, green below.
                    let (above, below) = (image.get_pixel(w / 2, h / 4).0, image.get_pixel(w / 2, 3 * h / 4).0);
                    assert!(above[0] > 150 && above[1] < 90 && below[1] > 90 && below[0] < 90, "{above:?} {below:?}");
                    seen.push(at);
                }
                Look::Gone(why) => panic!("it is gone: {why}"),
                _ => {}
            }
        }
        assert_eq!(seen.len(), 20);
        let ends = Instant::now();
        drop(camera);
        println!("off after {:?}", ends.elapsed());
        // It is free again for the next.
        assert!(matches!(open().map(|mut c| (0..50).find_map(|_| match c.next() { Look::New(..) => Some(true), Look::Gone(_) => Some(false), _ => None })), Ok(Some(true))));
    }
}
