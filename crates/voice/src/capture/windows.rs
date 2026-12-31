//! Recording on Windows: the WinMM waveIn interface, which reaches every
//! microphone Windows exposes (WASAPI devices are mapped for it).
//!
//! Devices are listed with their names. Recording asks for 16-bit mono PCM
//! and lets Windows' own mixer pick the nearest rate it supports; the engine
//! resamples to 16 kHz itself. An event handle is used instead of a callback
//! so a buffer is only touched by the thread that reads it, and closing the
//! device cannot race a callback.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::time::Duration;

use super::super::error::{ErrorKind, VoiceError};
use super::super::Microphone;
use super::{gone, Heard, Source};

type MmResult = u32;
type Hwavein = *mut c_void;

const WAVE_MAPPER: u32 = u32::MAX;
const CALLBACK_EVENT: u32 = 0x0005_0000;
const WAVE_FORMAT_PCM: u16 = 1;
const MMSYSERR_NOERROR: u32 = 0;
const WHDR_DONE: u32 = 0x0000_0001;
const WHDR_PREPARED: u32 = 0x0000_0002;
/// Asks the mapper which device it stands for.
const DRVM_MAPPER_PREFERRED_GET: u32 = 0x2015;
const WAIT_TIMEOUT: u32 = 258;
const WAIT_FAILED: u32 = 0xFFFF_FFFF;

/// Mono at the highest rate first. A device that offers no mono format gets
/// stereo, and the engine keeps its stronger channel.
const FORMATS: [(u32, u16); 8] = [
    (48_000, 1),
    (44_100, 1),
    (32_000, 1),
    (16_000, 1),
    (48_000, 2),
    (44_100, 2),
    (32_000, 2),
    (16_000, 2),
];

#[repr(C)]
struct WaveFormatEx {
    format_tag: u16,
    channels: u16,
    samples_per_sec: u32,
    avg_bytes_per_sec: u32,
    block_align: u16,
    bits_per_sample: u16,
    extra_size: u16,
}

#[repr(C)]
struct WaveHdr {
    data: *mut u8,
    buffer_length: u32,
    bytes_recorded: u32,
    user: usize,
    flags: u32,
    loops: u32,
    next: *mut WaveHdr,
    reserved: usize,
}

#[repr(C)]
struct WaveInCapsW {
    manufacturer: u16,
    product: u16,
    driver_version: u32,
    name: [u16; 32],
    formats: u32,
    channels: u16,
    reserved: u16,
}

#[link(name = "winmm")]
extern "system" {
    fn waveInGetNumDevs() -> u32;
    fn waveInGetDevCapsW(device: u32, caps: *mut WaveInCapsW, size: u32) -> MmResult;
    fn waveInOpen(handle: *mut Hwavein, device: u32, format: *const WaveFormatEx, callback: usize, instance: usize, flags: u32) -> MmResult;
    fn waveInClose(handle: Hwavein) -> MmResult;
    fn waveInPrepareHeader(handle: Hwavein, header: *mut WaveHdr, size: u32) -> MmResult;
    fn waveInUnprepareHeader(handle: Hwavein, header: *mut WaveHdr, size: u32) -> MmResult;
    fn waveInAddBuffer(handle: Hwavein, header: *mut WaveHdr, size: u32) -> MmResult;
    fn waveInStart(handle: Hwavein) -> MmResult;
    fn waveInStop(handle: Hwavein) -> MmResult;
    fn waveInReset(handle: Hwavein) -> MmResult;
    fn waveInMessage(handle: Hwavein, message: u32, first: usize, second: usize) -> MmResult;
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateEventW(attributes: *mut c_void, manual: i32, initial: i32, name: *const u16) -> *mut c_void;
    fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
    fn CloseHandle(handle: *mut c_void) -> i32;
}

fn device_name(caps: &WaveInCapsW) -> String {
    let end = caps.name.iter().position(|&c| c == 0).unwrap_or(caps.name.len());
    let name = String::from_utf16_lossy(&caps.name[..end]).trim().to_string();
    if name.is_empty() {
        "Microphone".to_string()
    } else {
        name
    }
}

fn caps(device: u32) -> Option<WaveInCapsW> {
    let mut caps = std::mem::MaybeUninit::<WaveInCapsW>::zeroed();
    // SAFETY: the buffer is valid for `size_of`, and WinMM fills it only on success.
    let rc = unsafe { waveInGetDevCapsW(device, caps.as_mut_ptr(), std::mem::size_of::<WaveInCapsW>() as u32) };
    (rc == MMSYSERR_NOERROR).then(|| unsafe { caps.assume_init() })
}

fn format(rate: u32, channels: u16) -> WaveFormatEx {
    let align = channels * 2;
    WaveFormatEx {
        format_tag: WAVE_FORMAT_PCM,
        channels,
        samples_per_sec: rate,
        avg_bytes_per_sec: rate * align as u32,
        block_align: align,
        bits_per_sample: 16,
        extra_size: 0,
    }
}

/// A completed buffer that is queued again: ready to fill, still prepared.
/// WinMM refuses a buffer that has lost `WHDR_PREPARED`.
fn requeued(flags: u32) -> u32 {
    flags & !WHDR_DONE
}

fn no_device() -> VoiceError {
    VoiceError::new(
        ErrorKind::NoMicrophone,
        "No microphone was found",
        "Connect one, then try again",
    )
}

fn no_sound() -> VoiceError {
    VoiceError::new(
        ErrorKind::NoSoundSystem,
        "Windows did not provide sound recording",
        "Check that sound recording works in another program, then try again",
    )
}

fn refused(code: MmResult) -> VoiceError {
    VoiceError::new(
        ErrorKind::PermissionDenied,
        format!("Windows did not open the microphone (error {code})"),
        "Allow the microphone in Settings, Privacy & security, Microphone, then try again",
    )
}

/// The default input device's index. Asked of the mapper: nothing is opened,
/// so looking at the list never touches a microphone.
fn default_device() -> Option<u32> {
    let (mut id, mut status) = (u32::MAX, 0u32);
    // SAFETY: the mapper takes the place of a handle in this question, and
    // both answers are written to live variables.
    let rc = unsafe { waveInMessage(WAVE_MAPPER as usize as Hwavein, DRVM_MAPPER_PREFERRED_GET, &mut id as *mut u32 as usize, &mut status as *mut u32 as usize) };
    (rc == MMSYSERR_NOERROR && id != u32::MAX).then_some(id)
}

/// Which of `count` buffers are full, from `next` on: Windows fills them in
/// the order they were given, and so they have to be read.
fn full(next: usize, count: usize, flags: impl Fn(usize) -> u32) -> usize {
    (0..count).take_while(|n| flags((next + n) % count) & WHDR_DONE != 0).count()
}

pub fn list() -> Result<Vec<Microphone>, VoiceError> {
    let count = unsafe { waveInGetNumDevs() };
    if count == 0 {
        return Err(no_device());
    }
    let default = default_device();
    let mut found = Vec::new();
    for device in 0..count {
        if let Some(caps) = caps(device) {
            found.push(Microphone {
                id: format!("winmm:{device}"),
                name: device_name(&caps),
                is_default: default == Some(device),
                muted: false,
            });
        }
    }
    if found.is_empty() {
        return Err(no_sound());
    }
    Ok(found)
}

pub struct Recording {
    handle: Hwavein,
    event: *mut c_void,
    rate: u32,
    channels: u16,
    name: String,
    headers: Vec<Box<WaveHdr>>,
    buffers: Vec<Box<[u8]>>,
    /// The buffer that is filled next.
    next: usize,
    /// Set when WinMM no longer accepts sound: the device went away.
    broken: bool,
}

impl Recording {
    pub fn open(id: Option<&str>) -> Result<Recording, VoiceError> {
        let devices = list().unwrap_or_default();
        let (device, name) = match id {
            Some(given) => {
                let index = given
                    .strip_prefix("winmm:")
                    .and_then(|n| n.parse::<u32>().ok())
                    .ok_or_else(|| gone(given, &devices))?;
                let caps = caps(index).ok_or_else(|| gone(given, &devices))?;
                (index, device_name(&caps))
            }
            None => {
                // WAVE_MAPPER follows the system's default microphone.
                let default = default_device();
                let name = default.and_then(caps).map(|c| device_name(&c)).unwrap_or_else(|| "Microphone".to_string());
                (WAVE_MAPPER, name)
            }
        };
        // SAFETY: a null security attribute and name create a private event.
        let event = unsafe { CreateEventW(null_mut(), 0, 0, null()) };
        if event.is_null() {
            return Err(VoiceError::new(ErrorKind::Internal, "Windows did not create a sound event", "Try again"));
        }
        let mut handle: Hwavein = null_mut();
        let mut rate = 0;
        let mut channels = 0u16;
        let mut last_error = 0;
        for (candidate, width) in FORMATS {
            let fmt = format(candidate, width);
            // SAFETY: a valid format, event handle and output handle; failures
            // leave the handle null.
            let rc = unsafe { waveInOpen(&mut handle, device, &fmt, event as usize, 0, CALLBACK_EVENT) };
            if rc == MMSYSERR_NOERROR && !handle.is_null() {
                rate = candidate;
                channels = width;
                break;
            }
            last_error = rc;
            handle = null_mut();
        }
        if rate == 0 {
            // SAFETY: the event is ours and is not used again.
            unsafe { CloseHandle(event) };
            if let (Some(given), 2) = (id, last_error) {
                return Err(gone(given, &devices));
            }
            return Err(if last_error == 6 { no_sound() } else { refused(last_error) });
        }
        // 20 ms per buffer, twelve of them: a busy machine has room.
        let bytes = (rate as usize / 50) * 2 * channels as usize;
        let mut recording = Recording {
            handle,
            event,
            rate,
            channels,
            name,
            headers: Vec::with_capacity(12),
            buffers: Vec::with_capacity(12),
            next: 0,
            broken: false,
        };
        let size = std::mem::size_of::<WaveHdr>() as u32;
        for _ in 0..12 {
            let mut buffer = vec![0u8; bytes].into_boxed_slice();
            let data = buffer.as_mut_ptr();
            let mut header = Box::new(WaveHdr {
                data,
                buffer_length: bytes as u32,
                bytes_recorded: 0,
                user: 0,
                flags: 0,
                loops: 0,
                next: null_mut(),
                reserved: 0,
            });
            let ptr: *mut WaveHdr = header.as_mut();
            recording.headers.push(header);
            recording.buffers.push(buffer);
            // SAFETY: the header and its buffer stay at these addresses until
            // `close_handles`, which unprepares them after resetting.
            let rc = unsafe { waveInPrepareHeader(recording.handle, ptr, size) };
            if rc != MMSYSERR_NOERROR {
                recording.close_handles();
                return Err(refused(rc));
            }
            let rc = unsafe { waveInAddBuffer(recording.handle, ptr, size) };
            if rc != MMSYSERR_NOERROR {
                recording.close_handles();
                return Err(refused(rc));
            }
        }
        // SAFETY: all buffers are queued and the device is open.
        let rc = unsafe { waveInStart(recording.handle) };
        if rc != MMSYSERR_NOERROR {
            recording.close_handles();
            return Err(refused(rc));
        }
        Ok(recording)
    }

    fn close_handles(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: stopping and resetting return every buffer; unprepared
            // headers are safe to free after that.
            unsafe {
                waveInStop(self.handle);
                waveInReset(self.handle);
                let size = std::mem::size_of::<WaveHdr>() as u32;
                for header in &mut self.headers {
                    waveInUnprepareHeader(self.handle, header.as_mut(), size);
                }
                waveInClose(self.handle);
            }
            self.handle = null_mut();
        }
        if !self.event.is_null() {
            // SAFETY: the event was created by `CreateEventW` and is ours.
            unsafe { CloseHandle(self.event) };
            self.event = null_mut();
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.close_handles();
        self.headers.clear();
        self.buffers.clear();
    }
}

impl Source for Recording {
    fn rate(&self) -> u32 {
        self.rate
    }

    fn channels(&self) -> usize {
        self.channels as usize
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn read(&mut self) -> Result<Heard, VoiceError> {
        if self.broken {
            return Err(VoiceError::new(ErrorKind::MicrophoneGone, "The microphone was disconnected", "Connect it and try again"));
        }
        // SAFETY: `event` is a valid auto-reset event until `Drop`.
        let waited = unsafe { WaitForSingleObject(self.event, 50) };
        if waited == WAIT_TIMEOUT {
            return Ok(Heard::Nothing);
        }
        if waited == WAIT_FAILED {
            return Err(VoiceError::new(ErrorKind::Internal, "Windows stopped waiting for sound", "Start voice again"));
        }
        let mut sound: Vec<f32> = Vec::new();
        let size = std::mem::size_of::<WaveHdr>() as u32;
        let count = self.headers.len();
        // SAFETY: Windows writes the flags from a thread of its own.
        let full = full(self.next, count, |at| unsafe { std::ptr::read_volatile(&self.headers[at].flags) });
        for _ in 0..full {
            let header = &mut self.headers[self.next];
            self.next = (self.next + 1) % count;
            // SAFETY: the header was completed by WinMM and its buffer is ours.
            let recorded = header.bytes_recorded as usize;
            // SAFETY: the buffer is `buffer_length` bytes and the data is valid
            // until the header is queued again.
            let bytes = unsafe { std::slice::from_raw_parts(header.data, recorded.min(header.buffer_length as usize)) };
            sound.extend(bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0));
            header.bytes_recorded = 0;
            header.flags = requeued(header.flags);
            // SAFETY: the same prepared header and live buffer are queued again.
            let rc = unsafe { waveInAddBuffer(self.handle, header.as_mut() as *mut WaveHdr, size) };
            if rc != MMSYSERR_NOERROR {
                self.broken = true;
                if !sound.is_empty() {
                    return Ok(Heard::Sound(sound));
                }
                return Err(VoiceError::new(ErrorKind::MicrophoneGone, "The microphone was disconnected", "Connect it and try again"));
            }
        }
        if sound.is_empty() {
            return Ok(Heard::Nothing);
        }
        Ok(Heard::Sound(sound))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wave_format_is_sixteen_bit_pcm() {
        let f = format(48_000, 1);
        assert_eq!((f.format_tag, f.channels, f.bits_per_sample), (WAVE_FORMAT_PCM, 1, 16));
        assert_eq!((f.avg_bytes_per_sec, f.block_align), (96_000, 2));
        let stereo = format(44_100, 2);
        assert_eq!((stereo.channels, stereo.avg_bytes_per_sec, stereo.block_align), (2, 176_400, 4));
    }

    /// Read late, the last buffers and the first are full: the last are older.
    #[test]
    fn full_buffers_are_read_from_the_oldest_on() {
        let done = [true, true, false, false, true, true];
        let flags = |at: usize| if done[at] { WHDR_DONE | WHDR_PREPARED } else { WHDR_PREPARED };
        assert_eq!(full(4, 6, flags), 4);
        assert_eq!(full(2, 6, flags), 0);
        assert_eq!(full(3, 6, |_| WHDR_DONE), 6);
    }

    #[test]
    fn a_buffer_queued_again_stays_prepared() {
        assert_eq!(requeued(WHDR_PREPARED | WHDR_DONE), WHDR_PREPARED);
        assert_eq!(requeued(WHDR_PREPARED), WHDR_PREPARED);
    }
}
