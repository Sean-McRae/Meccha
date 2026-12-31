//! A camera on Windows, read with the system's own Media Foundation. Its
//! libraries are looked for only now: some editions of Windows come without
//! them, and Meccha has to start there all the same.

use crate::stream::{Look, Views};
use image::RgbImage;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::{s, w, Interface, GUID, HRESULT, PCSTR, PCWSTR, PWSTR};
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMFActivate, IMFAttributes, IMFMediaSource, IMFMediaType, IMFSample, IMFSourceReader, MFMediaType_Video, MFVideoFormat_RGB32, MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};

const WAIT: Duration = Duration::from_millis(100);
/// As wide as the pictures of other sources.
const WIDE: u32 = 640;
/// So long a camera has to end by itself before it is switched off.
const ENDS: Duration = Duration::from_millis(400);

type Start = unsafe extern "system" fn(u32, u32) -> HRESULT;
type End = unsafe extern "system" fn() -> HRESULT;
type NewAttributes = unsafe extern "system" fn(*mut Option<IMFAttributes>, u32) -> HRESULT;
type NewType = unsafe extern "system" fn(*mut Option<IMFMediaType>) -> HRESULT;
type Devices = unsafe extern "system" fn(*mut c_void, *mut *mut Option<IMFActivate>, *mut u32) -> HRESULT;
type ReadSource = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut Option<IMFSourceReader>) -> HRESULT;
#[cfg(test)]
type ReadAddress = unsafe extern "system" fn(PCWSTR, *mut c_void, *mut Option<IMFSourceReader>) -> HRESULT;

/// Media Foundation, started for as long as this lives.
struct Media {
    end: End,
    attributes: NewAttributes,
    kind: NewType,
    devices: Devices,
    reads: ReadSource,
    #[cfg(test)]
    reads_file: ReadAddress,
}

/// SAFETY of the caller: `T` is the type of that function of the system.
unsafe fn function<T: Copy>(library: PCWSTR, name: PCSTR) -> Result<T, String> {
    const { assert!(size_of::<T>() == size_of::<usize>()) };
    let found = unsafe { LoadLibraryExW(library, None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok().and_then(|l| GetProcAddress(l, name)) };
    let found = found.ok_or("this edition of Windows comes without the parts that open a camera (the Media Feature Pack adds them)")?;
    Ok(unsafe { std::mem::transmute_copy(&found) })
}

impl Media {
    fn start() -> Result<Media, String> {
        // SAFETY: the types are those of the documentation; COM is used on
        // this thread only, and that it was there already is no error.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let (plat, mf, rw) = (w!("mfplat.dll"), w!("mf.dll"), w!("mfreadwrite.dll"));
            let start: Start = function(plat, s!("MFStartup"))?;
            let media = Media {
                end: function(plat, s!("MFShutdown"))?,
                attributes: function(plat, s!("MFCreateAttributes"))?,
                kind: function(plat, s!("MFCreateMediaType"))?,
                devices: function(mf, s!("MFEnumDeviceSources"))?,
                reads: function(rw, s!("MFCreateSourceReaderFromMediaSource"))?,
                #[cfg(test)]
                reads_file: function(rw, s!("MFCreateSourceReaderFromURL"))?,
            };
            if let Err(e) = start(MF_VERSION, 0).ok() {
                std::mem::forget(media);
                return Err(why(e));
            }
            Ok(media)
        }
    }

    fn attributes(&self) -> Result<IMFAttributes, String> {
        let mut out = None;
        // SAFETY: the place for the answer lives through the call.
        unsafe { (self.attributes)(&mut out, 2) }.ok().map_err(why)?;
        out.ok_or_else(nothing)
    }

    /// The cameras there are, by their names. Opens none.
    fn cameras(&self) -> Result<Vec<(String, IMFActivate)>, String> {
        let wanted = self.attributes()?;
        let (mut all, mut count) = (std::ptr::null_mut::<Option<IMFActivate>>(), 0u32);
        // SAFETY: Windows fills an array of `count`, which is ours to free.
        unsafe {
            wanted.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID).map_err(why)?;
            (self.devices)(wanted.as_raw(), &mut all, &mut count).ok().map_err(why)?;
            let mut out = Vec::new();
            for i in 0..count as usize {
                if let Some(one) = std::ptr::read(all.add(i)) {
                    out.push((named(&one), one));
                }
            }
            CoTaskMemFree(Some(all.cast_const().cast()));
            Ok(out)
        }
    }

    /// `reads` opens a reader that gives pictures as the screen has them.
    fn reader(&self, reads: impl FnOnce(*mut c_void, &mut Option<IMFSourceReader>) -> HRESULT) -> Result<IMFSourceReader, String> {
        let wanted = self.attributes()?;
        let mut out = None;
        // SAFETY: plain calls on objects that live.
        unsafe { wanted.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1) }.map_err(why)?;
        reads(wanted.as_raw(), &mut out).ok().map_err(why)?;
        out.ok_or_else(nothing)
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        // SAFETY: once for the one start.
        let _ = unsafe { (self.end)() };
    }
}

fn nothing() -> String {
    "Windows gave no answer".into()
}

/// What an error means to the person.
fn why(e: windows::core::Error) -> String {
    match e.code().0 as u32 {
        0x8007_0005 => "Windows does not let programs use it. The person allows it in the settings of Windows, under Privacy & security, Camera".into(),
        0xC00D_3704 | 0xC00D_3EA3 => "another program is using it".into(),
        0xC00D_3EA2 => "it was unplugged".into(),
        code => format!("Windows says: {} ({code:#010x})", e.message().trim().trim_end_matches('.')),
    }
}

fn named(one: &IMFActivate) -> String {
    let (mut name, mut length) = (PWSTR::null(), 0);
    // SAFETY: Windows allocates the text, which is ours to free.
    unsafe {
        if one.GetAllocatedString(&MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, &mut name, &mut length).is_err() || name.is_null() {
            return "camera".into();
        }
        let text = String::from_utf16_lossy(name.as_wide());
        CoTaskMemFree(Some(name.0.cast_const().cast()));
        text
    }
}

/// Two numbers in one, as Windows keeps sizes and rates.
fn pair(of: &IMFMediaType, key: &GUID) -> Option<(u32, u32)> {
    // SAFETY: a plain question to an object that lives.
    let both = unsafe { of.GetUINT64(key) }.ok()?;
    Some(((both >> 32) as u32, both as u32))
}

/// How well a size and a rate suit: the lower the better. About as wide as
/// wanted, and often enough that a wave is not missed.
fn unfit(w: u32, h: u32, rate: (u32, u32)) -> u32 {
    let rate = rate.0 / rate.1.max(1);
    if w == 0 || h == 0 {
        return u32::MAX;
    }
    w.abs_diff(WIDE) + 200 * 24u32.saturating_sub(rate) + if w < 320 { 5_000 } else { 0 }
}

const FIRST: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

/// Has the reader give pictures of four bytes a point.
fn settles(media: &Media, reader: &IMFSourceReader) -> Result<(), String> {
    // SAFETY: plain calls on objects that live.
    unsafe {
        let kinds: Vec<IMFMediaType> = (0..500).map_while(|i| reader.GetNativeMediaType(FIRST, i).ok()).collect();
        let suits = |k: &IMFMediaType| {
            let (w, h) = pair(k, &MF_MT_FRAME_SIZE).unwrap_or_default();
            unfit(w, h, pair(k, &MF_MT_FRAME_RATE).unwrap_or_default())
        };
        let best = kinds.iter().min_by_key(|k| suits(k));
        if let Some(best) = best {
            // Where it is not taken, the next step finds another way.
            let _ = reader.SetCurrentMediaType(FIRST, None, best);
        }
        let mut last = nothing();
        for exact in [true, false] {
            let mut wanted = None;
            (media.kind)(&mut wanted).ok().map_err(why)?;
            let wanted = wanted.ok_or_else(nothing)?;
            wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(why)?;
            wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).map_err(why)?;
            for key in [&MF_MT_FRAME_SIZE, &MF_MT_FRAME_RATE] {
                if let Some(both) = best.filter(|_| exact).and_then(|b| b.GetUINT64(key).ok()) {
                    wanted.SetUINT64(key, both).map_err(why)?;
                }
            }
            match reader.SetCurrentMediaType(FIRST, None, &wanted) {
                Ok(()) => return Ok(()),
                Err(e) => last = why(e),
            }
        }
        Err(last)
    }
}

/// Width, height and the bytes of a row, below zero where the last comes
/// first.
fn layout(reader: &IMFSourceReader) -> Result<(u32, u32, i32), String> {
    // SAFETY: plain questions to objects that live.
    unsafe {
        let now = reader.GetCurrentMediaType(FIRST).map_err(why)?;
        let (w, h) = pair(&now, &MF_MT_FRAME_SIZE).filter(|(w, h)| (1..=16_384).contains(w) && (1..=16_384).contains(h)).ok_or("the size of its pictures is not known")?;
        let row = now.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(w as i32 * 4, |s| s as i32);
        Ok((w, h, row))
    }
}

/// Rows of blue, green, red and one byte more, as a picture.
fn rows(w: u32, h: u32, row: impl Fn(u32) -> *const u8) -> RgbImage {
    let mut out = Vec::with_capacity(w as usize * h as usize * 3);
    for y in 0..h {
        // SAFETY: the caller has seen that each row has `w` points.
        let line = unsafe { std::slice::from_raw_parts(row(y), w as usize * 4) };
        out.extend(line.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]));
    }
    let image = RgbImage::from_raw(w, h, out).expect("as many as were read");
    if w <= WIDE + WIDE / 2 {
        return image;
    }
    image::imageops::thumbnail(&image, WIDE, (u64::from(h) * u64::from(WIDE) / u64::from(w)).max(1) as u32)
}

fn picture(sample: &IMFSample, (w, h, stride): (u32, u32, i32)) -> Result<RgbImage, String> {
    // SAFETY: what is locked stays where it is until it is given back, and
    // nothing is read outside of it.
    unsafe {
        if let Ok(buffer) = sample.GetBufferByIndex(0).and_then(|b| b.cast::<IMF2DBuffer>()) {
            // This one knows itself where its first row is.
            let (mut top, mut pitch) = (std::ptr::null_mut(), 0i32);
            buffer.Lock2D(&mut top, &mut pitch).map_err(why)?;
            let good = !top.is_null() && pitch.unsigned_abs() >= w * 4;
            let image = good.then(|| rows(w, h, |y| top.offset(y as isize * pitch as isize).cast_const()));
            let _ = buffer.Unlock2D();
            return image.ok_or_else(nothing);
        }
        let buffer = sample.ConvertToContiguousBuffer().map_err(why)?;
        let (mut start, mut length) = (std::ptr::null_mut(), 0u32);
        buffer.Lock(&mut start, None, Some(&mut length)).map_err(why)?;
        let row = stride.unsigned_abs() as usize;
        let good = !start.is_null() && row >= w as usize * 4 && row * h as usize <= length as usize;
        let image = good.then(|| rows(w, h, |y| start.add(row * if stride < 0 { h - 1 - y } else { y } as usize).cast_const()));
        let _ = buffer.Unlock();
        image.ok_or_else(nothing)
    }
}

type Gives = SyncSender<(Instant, RgbImage)>;

/// Hands on every picture until it is over or nobody wants more.
fn reads(media: &Media, reader: &IMFSourceReader, give: &Gives, stop: &AtomicBool) -> Result<(), String> {
    settles(media, reader)?;
    let mut form = layout(reader)?;
    while !stop.load(Ordering::SeqCst) {
        let (mut flags, mut sample) = (0u32, None);
        // SAFETY: the places for the answers live through the call.
        unsafe { reader.ReadSample(FIRST, 0, None, Some(&mut flags), None, Some(&mut sample)) }.map_err(why)?;
        let at = Instant::now();
        if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
            form = layout(reader)?;
        }
        if let Some(sample) = sample.filter(|_| !stop.load(Ordering::SeqCst)) {
            // For who is slow, pictures are let go, not kept.
            if let Err(TrySendError::Disconnected(_)) = give.try_send((at, picture(&sample, form)?)) {
                break;
            }
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            break;
        }
    }
    Ok(())
}

/// The open camera, to switch it off from outside.
struct Source(IMFMediaSource);
// SAFETY: sources of Media Foundation may be used from every thread.
unsafe impl Send for Source {}

impl Source {
    fn off(&self) {
        // SAFETY: a second time it only says that it was off.
        let _ = unsafe { self.0.Shutdown() };
    }
}

pub struct Camera {
    pictures: Receiver<(Instant, RgbImage)>,
    stop: Arc<AtomicBool>,
    source: Arc<Mutex<Option<Source>>>,
    ended: Arc<Mutex<String>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Camera {
    /// Comes back at once; whether it opened is told by the first look.
    pub fn open() -> Result<Camera, String> {
        Camera::with(|media, source, stop| {
            let Some((_, camera)) = media.cameras()?.into_iter().next() else { return Err("no camera is connected".into()) };
            if stop.load(Ordering::SeqCst) {
                return Err(String::new());
            }
            // SAFETY: plain calls; from here on it is switched on.
            let opened: IMFMediaSource = unsafe { camera.ActivateObject() }.map_err(why)?;
            *source.lock().unwrap_or_else(|p| p.into_inner()) = Some(Source(opened.clone()));
            media.reader(|wanted, out| unsafe { (media.reads)(opened.as_raw(), wanted, out) })
        })
    }

    fn with(opens: impl FnOnce(&Media, &Mutex<Option<Source>>, &AtomicBool) -> Result<IMFSourceReader, String> + Send + 'static) -> Result<Camera, String> {
        let (give, pictures) = sync_channel(4);
        let (stop, source, ended) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None::<Source>)), Arc::new(Mutex::new(String::new())));
        let (stops, opened, says) = (stop.clone(), source.clone(), ended.clone());
        let thread = std::thread::Builder::new().name("watch-camera".into()).spawn(move || {
            let done = Media::start().and_then(|media| {
                let reader = opens(&media, &opened, &stops);
                let done = reader.and_then(|reader| reads(&media, &reader, &give, &stops));
                // Off before the system's parts are given back.
                if let Some(source) = opened.lock().unwrap_or_else(|p| p.into_inner()).take() {
                    source.off();
                }
                done
            });
            if let Err(why) = done {
                *says.lock().unwrap_or_else(|p| p.into_inner()) = why;
            }
        });
        let thread = thread.map_err(|e| format!("The watching could not begin: {e}."))?;
        Ok(Camera { pictures, stop, source, ended, thread: Some(thread) })
    }
}

impl Views for Camera {
    fn next(&mut self) -> Look {
        match self.pictures.recv_timeout(WAIT) {
            // What has waited is old: the newest is what is there now.
            Ok(picture) => {
                let (at, image) = self.pictures.try_iter().last().unwrap_or(picture);
                Look::New(at, image)
            }
            Err(RecvTimeoutError::Timeout) => Look::Same(Instant::now()),
            Err(RecvTimeoutError::Disconnected) => {
                if let Some(thread) = self.thread.take() {
                    let _ = thread.join();
                }
                Look::Gone(self.ended.lock().unwrap_or_else(|p| p.into_inner()).clone())
            }
        }
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let until = Instant::now() + ENDS;
        while self.thread.as_ref().is_some_and(|t| !t.is_finished()) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        // One that hangs is switched off all the same: that ends its read.
        if let Some(source) = self.source.lock().unwrap_or_else(|p| p.into_inner()).take() {
            source.off();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A film without any packing: `count` pictures, red above and green
    /// below, with a white square that goes to the right along the top.
    fn film(w: u32, h: u32, count: u32) -> Vec<u8> {
        let part = |name: &[u8; 4], body: &[u8]| [name.as_slice(), &(body.len() as u32).to_le_bytes(), body].concat();
        let numbers = |all: &[u32]| all.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
        let size = w * h * 3;
        let head = numbers(&[100_000, size * 10, 0, 0x10, count, 0, 1, size, w, h, 0, 0, 0, 0]);
        let stream = [b"vidsDIB ".to_vec(), numbers(&[0, 0, 0, 1, 10, 0, count, size, u32::MAX, 0, 0]), [(w as u16).to_le_bytes(), (h as u16).to_le_bytes()].concat()].concat();
        let form = [numbers(&[40, w, h]), vec![1, 0, 24, 0], numbers(&[0, size, 0, 0, 0, 0])].concat();
        let about = part(b"LIST", &[b"strl".to_vec(), part(b"strh", &stream), part(b"strf", &form)].concat());
        let heads = part(b"LIST", &[b"hdrl".to_vec(), part(b"avih", &head), about].concat());
        let (mut pictures, mut index) = (b"movi".to_vec(), Vec::new());
        for k in 0..count {
            let mut one = Vec::with_capacity(size as usize);
            // The last row comes first, and blue before red.
            for y in (0..h).rev() {
                for x in 0..w {
                    let square = y < 40 && x / 40 == k;
                    one.extend(if square { [255, 255, 255] } else if y < h / 2 { [0, 0, 220] } else { [0, 200, 0] });
                }
            }
            index.extend([b"00db".to_vec(), numbers(&[0x10, pictures.len() as u32, size])].concat());
            pictures.extend(part(b"00db", &one));
        }
        part(b"RIFF", &[b"AVI ".to_vec(), heads, part(b"LIST", &pictures), part(b"idx1", &index)].concat())
    }

    /// The way from the reader to the pictures, on a film in place of a
    /// camera, which no test opens.
    #[test]
    fn pictures_come_upright_in_their_colors_and_in_order() {
        let path = std::env::temp_dir().join(format!("meccha-camera-{}.avi", std::process::id()));
        std::fs::write(&path, film(320, 240, 8)).unwrap();
        let name: Vec<u16> = path.to_string_lossy().encode_utf16().chain([0]).collect();
        let mut camera = Camera::with(move |media, _, _| media.reader(|wanted, out| unsafe { (media.reads_file)(PCWSTR(name.as_ptr()), wanted, out) })).unwrap();
        let (mut seen, mut last) = (Vec::new(), Instant::now());
        let gone = loop {
            match camera.next() {
                Look::New(at, image) => {
                    assert_eq!(image.dimensions(), (320, 240));
                    assert!(at >= last);
                    last = at;
                    let near = |x, y, ink: [u8; 3]| image.get_pixel(x, y).0.iter().zip(ink).all(|(a, b)| a.abs_diff(b) < 30);
                    assert!(near(310, 60, [220, 0, 0]) && near(310, 200, [0, 200, 0]), "{:?} {:?}", image.get_pixel(310, 60), image.get_pixel(310, 200));
                    seen.push((0..8).find(|k| near(k * 40 + 20, 20, [255, 255, 255])).expect("the square"));
                }
                Look::Gone(why) => break why,
                _ => {}
            }
        };
        let _ = std::fs::remove_file(&path);
        assert_eq!(gone, "");
        assert!(!seen.is_empty() && seen.windows(2).all(|p| p[0] < p[1]), "{seen:?}");
        println!("pictures seen: {seen:?}");
    }

    /// Lists them and opens none.
    #[test]
    fn the_cameras_are_listed_without_opening_one() {
        let names = std::thread::spawn(|| Media::start().and_then(|m| Ok(m.cameras()?.into_iter().map(|(name, _)| name).collect::<Vec<_>>()))).join().unwrap();
        println!("cameras: {names:?}");
        assert!(names.is_ok_and(|all| all.iter().all(|name| !name.is_empty())));
    }

    #[test]
    fn a_size_near_enough_that_comes_often_is_taken() {
        let of = [(1920, 1080, (30, 1)), (640, 480, (30, 1)), (640, 480, (5, 1)), (176, 144, (30, 1)), (1280, 720, (10, 1))];
        assert_eq!(of.iter().min_by_key(|(w, h, r)| unfit(*w, *h, *r)), Some(&(640, 480, (30, 1))));
        assert!(why(windows::core::Error::from_hresult(HRESULT(0x8007_0005_u32 as i32))).contains("Privacy"));
    }
}
