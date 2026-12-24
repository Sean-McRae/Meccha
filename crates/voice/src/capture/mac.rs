//! Recording on macOS: Core Audio's device list, and an Audio Queue on the
//! chosen device. These are C interfaces that are part of the system, so
//! they are declared here and need no other crate.

use std::ffi::{c_char, c_void};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Duration;

use super::super::error::{ErrorKind, VoiceError};
use super::super::Microphone;
use super::{gone, none_found, Heard, Source};

type Status = i32;

#[repr(C)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

#[repr(C)]
struct Format {
    sample_rate: f64,
    format: u32,
    flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels: u32,
    bits: u32,
    reserved: u32,
}

#[repr(C)]
struct Buffer {
    capacity: u32,
    data: *mut c_void,
    size: u32,
    user: *mut c_void,
    packet_capacity: u32,
    packets: *mut c_void,
    packet_count: u32,
}

type Queue = *mut c_void;
type Callback = unsafe extern "C" fn(*mut c_void, Queue, *mut Buffer, *const c_void, u32, *const c_void);

#[link(name = "CoreAudio", kind = "framework")]
extern "C" {
    fn AudioObjectGetPropertyDataSize(object: u32, address: *const Address, qualifier_size: u32, qualifier: *const c_void, size: *mut u32) -> Status;
    fn AudioObjectGetPropertyData(object: u32, address: *const Address, qualifier_size: u32, qualifier: *const c_void, size: *mut u32, data: *mut c_void) -> Status;
}

#[link(name = "AudioToolbox", kind = "framework")]
extern "C" {
    fn AudioQueueNewInput(format: *const Format, callback: Callback, user: *mut c_void, run_loop: *const c_void, mode: *const c_void, flags: u32, queue: *mut Queue) -> Status;
    fn AudioQueueSetProperty(queue: Queue, id: u32, data: *const c_void, size: u32) -> Status;
    fn AudioQueueAllocateBuffer(queue: Queue, size: u32, buffer: *mut *mut Buffer) -> Status;
    fn AudioQueueEnqueueBuffer(queue: Queue, buffer: *mut Buffer, packet_count: u32, packets: *const c_void) -> Status;
    fn AudioQueueStart(queue: Queue, at: *const c_void) -> Status;
    fn AudioQueueStop(queue: Queue, immediate: u8) -> Status;
    fn AudioQueueDispose(queue: Queue, immediate: u8) -> Status;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFStringCreateWithBytes(allocator: *const c_void, bytes: *const u8, length: isize, encoding: u32, external: u8) -> *const c_void;
    fn CFStringGetCString(string: *const c_void, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFRelease(object: *const c_void);
}

const SYSTEM: u32 = 1;
const UTF8: u32 = 0x0800_0100;

const fn code(name: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*name)
}

fn property(object: u32, name: &[u8; 4], scope: &[u8; 4]) -> Option<Vec<u8>> {
    let address = Address { selector: code(name), scope: code(scope), element: 0 };
    let mut size = 0;
    // SAFETY: the address outlives the calls, and the second one writes at
    // most `size` bytes into a buffer of that size.
    unsafe {
        if AudioObjectGetPropertyDataSize(object, &address, 0, null(), &mut size) != 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        if AudioObjectGetPropertyData(object, &address, 0, null(), &mut size, data.as_mut_ptr().cast()) != 0 {
            return None;
        }
        data.truncate(size as usize);
        Some(data)
    }
}

fn number(object: u32, name: &[u8; 4], scope: &[u8; 4]) -> Option<u32> {
    Some(u32::from_ne_bytes(property(object, name, scope)?.get(..4)?.try_into().ok()?))
}

fn string(object: u32, name: &[u8; 4]) -> Option<String> {
    let data = property(object, name, b"glob")?;
    let string = usize::from_ne_bytes(data.get(..8)?.try_into().ok()?) as *const c_void;
    if string.is_null() {
        return None;
    }
    let mut text = [0u8; 512];
    // SAFETY: Core Audio gave us this string to release; the buffer's true
    // size is passed, and the result ends with a zero byte.
    unsafe {
        let ok = CFStringGetCString(string, text.as_mut_ptr().cast(), text.len() as isize, UTF8);
        CFRelease(string);
        if ok == 0 {
            return None;
        }
    }
    let end = text.iter().position(|b| *b == 0)?;
    Some(String::from_utf8_lossy(&text[..end]).into_owned())
}

/// Input channels: the sum over an `AudioBufferList`, which is a count,
/// padding, and for each buffer its channels, size and data pointer.
fn channels(device: u32) -> usize {
    let list = property(device, b"slay", b"inpt").unwrap_or_default();
    let word = |at: usize| list.get(at..at + 4).map_or(0, |b| u32::from_ne_bytes(b.try_into().unwrap_or_default()) as usize);
    (0..word(0)).map(|n| word(8 + 16 * n)).sum()
}

struct Device {
    object: u32,
    microphone: Microphone,
}

fn devices() -> Result<Vec<Device>, VoiceError> {
    let ids = property(SYSTEM, b"dev#", b"glob").ok_or_else(|| {
        VoiceError::new(ErrorKind::NoSoundSystem, "macOS did not list its sound devices", "Log in to the Mac's own screen, then try again")
    })?;
    let default = number(SYSTEM, b"dIn ", b"glob");
    let ids = ids.chunks_exact(4).map(|b| u32::from_ne_bytes(b.try_into().unwrap_or_default()));
    let device = |object: u32| {
        let id = string(object, b"uid ")?;
        let microphone = Microphone {
            name: string(object, b"lnam").unwrap_or_else(|| id.clone()),
            id,
            is_default: default == Some(object),
            muted: number(object, b"mute", b"inpt") == Some(1),
        };
        Some(Device { object, microphone })
    };
    Ok(ids.filter(|id| channels(*id) > 0).filter_map(device).collect())
}

pub fn list() -> Result<Vec<Microphone>, VoiceError> {
    Ok(devices()?.into_iter().map(|d| d.microphone).collect())
}

pub struct Recording {
    queue: Queue,
    device: u32,
    rate: u32,
    channels: usize,
    name: String,
    muted: bool,
    sound: Receiver<Vec<f32>>,
    /// Owned here, used by the callback until the queue is disposed of.
    sender: *mut Sender<Vec<f32>>,
}

/// Runs on a thread of the system for each full buffer.
unsafe extern "C" fn deliver(user: *mut c_void, queue: Queue, buffer: *mut Buffer, _: *const c_void, _: u32, _: *const c_void) {
    // SAFETY: `user` is the sender `Recording` frees only after the queue is
    // gone, and the buffer is ours until it is enqueued again.
    unsafe {
        let sender = &*user.cast::<Sender<Vec<f32>>>();
        let samples = std::slice::from_raw_parts((*buffer).data.cast::<f32>(), (*buffer).size as usize / 4);
        let _ = sender.send(samples.to_vec());
        AudioQueueEnqueueBuffer(queue, buffer, 0, null());
    }
}

fn refused(name: &str, status: Status) -> VoiceError {
    VoiceError::new(
        ErrorKind::PermissionDenied,
        format!("macOS did not open {name} (error {status})"),
        "Allow your terminal under System Settings, Privacy & Security, Microphone, then restart the terminal",
    )
}

impl Recording {
    pub fn open(id: Option<&str>) -> Result<Recording, VoiceError> {
        let devices = devices()?;
        let chosen = match id {
            Some(id) => devices.iter().find(|d| d.microphone.id == id),
            None => devices.iter().find(|d| d.microphone.is_default).or(devices.first()),
        };
        let Some(Device { object, microphone }) = chosen else {
            let others: Vec<Microphone> = devices.iter().map(|d| d.microphone.clone()).collect();
            return Err(id.map_or_else(none_found, |id| gone(id, &others)));
        };
        let rate = property(*object, b"nsrt", b"glob")
            .and_then(|b| Some(f64::from_ne_bytes(b.get(..8)?.try_into().ok()?)))
            .filter(|rate| *rate >= 8000.0)
            .unwrap_or(48_000.0);
        let channels = channels(*object).max(1);
        let frame = 4 * channels as u32;
        // Interleaved 32-bit floats at the device's own rate.
        let format = Format {
            sample_rate: rate,
            format: code(b"lpcm"),
            flags: 1 | 8,
            bytes_per_packet: frame,
            frames_per_packet: 1,
            bytes_per_frame: frame,
            channels: channels as u32,
            bits: 32,
            reserved: 0,
        };
        let (sender, sound) = channel();
        let mut recording = Recording {
            queue: null_mut(),
            device: *object,
            rate: rate as u32,
            channels,
            name: microphone.name.clone(),
            muted: false,
            sound,
            sender: Box::into_raw(Box::new(sender)),
        };
        let check = |status: Status| if status == 0 { Ok(()) } else { Err(refused(&microphone.name, status)) };
        // SAFETY: every pointer is valid for its call; `sender` lives until
        // `Drop` has disposed of the queue, also when a step here fails.
        unsafe {
            check(AudioQueueNewInput(&format, deliver, recording.sender.cast(), null(), null(), 0, &mut recording.queue))?;
            let uid = CFStringCreateWithBytes(null(), microphone.id.as_ptr(), microphone.id.len() as isize, UTF8, 0);
            if !uid.is_null() {
                let status = AudioQueueSetProperty(recording.queue, code(b"aqcd"), (&raw const uid).cast(), 8);
                CFRelease(uid);
                check(status)?;
            }
            // Ten buffers of 20 ms: room for a busy machine.
            for _ in 0..10 {
                let mut buffer = null_mut();
                check(AudioQueueAllocateBuffer(recording.queue, frame * (recording.rate / 50), &mut buffer))?;
                check(AudioQueueEnqueueBuffer(recording.queue, buffer, 0, null()))?;
            }
            check(AudioQueueStart(recording.queue, null()))?;
        }
        Ok(recording)
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        // SAFETY: stopping and disposing at once end all callbacks, and only
        // then is the sender they use freed.
        unsafe {
            if !self.queue.is_null() {
                AudioQueueStop(self.queue, 1);
                AudioQueueDispose(self.queue, 1);
            }
            drop(Box::from_raw(self.sender));
        }
    }
}

impl Source for Recording {
    fn rate(&self) -> u32 {
        self.rate
    }

    fn channels(&self) -> usize {
        self.channels
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn read(&mut self) -> Result<Heard, VoiceError> {
        let muted = number(self.device, b"mute", b"inpt") == Some(1);
        if muted != self.muted {
            self.muted = muted;
            return Ok(Heard::Muted(muted));
        }
        if let Ok(mut sound) = self.sound.recv_timeout(Duration::from_millis(100)) {
            sound.extend(self.sound.try_iter().flatten());
            return Ok(Heard::Sound(sound));
        }
        if number(self.device, b"livn", b"glob") == Some(1) {
            return Ok(Heard::Nothing);
        }
        Err(gone(&self.name, &[]))
    }
}
