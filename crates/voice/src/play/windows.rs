//! Playing on Windows: the WinMM waveOut interface, which reaches the
//! loudspeaker the person has chosen and takes any rate. Declared here like
//! the recording in `capture::windows`.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use super::{refused, Speaker, VoiceError, AHEAD, PIECE};

type MmResult = u32;
type Hwaveout = *mut c_void;

const WAVE_MAPPER: u32 = u32::MAX;
const CALLBACK_EVENT: u32 = 0x0005_0000;
const WHDR_DONE: u32 = 0x0000_0001;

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

#[link(name = "winmm")]
extern "system" {
    fn waveOutOpen(handle: *mut Hwaveout, device: u32, format: *const WaveFormatEx, callback: usize, instance: usize, flags: u32) -> MmResult;
    fn waveOutClose(handle: Hwaveout) -> MmResult;
    fn waveOutPrepareHeader(handle: Hwaveout, header: *mut WaveHdr, size: u32) -> MmResult;
    fn waveOutUnprepareHeader(handle: Hwaveout, header: *mut WaveHdr, size: u32) -> MmResult;
    fn waveOutWrite(handle: Hwaveout, header: *mut WaveHdr, size: u32) -> MmResult;
    fn waveOutReset(handle: Hwaveout) -> MmResult;
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateEventW(attributes: *mut c_void, manual: i32, initial: i32, name: *const u16) -> *mut c_void;
    fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
    fn CloseHandle(handle: *mut c_void) -> i32;
}

const SIZE: u32 = std::mem::size_of::<WaveHdr>() as u32;

pub struct Playing {
    handle: Hwaveout,
    event: *mut c_void,
    /// Header and sound of each piece; both stay where they are while the
    /// device is open.
    pieces: Vec<(Box<WaveHdr>, Box<[i16]>)>,
    next: usize,
}

impl Playing {
    pub fn open(rate: u32) -> Result<Playing, VoiceError> {
        // SAFETY: a null security attribute and name create a private event.
        let event = unsafe { CreateEventW(null_mut(), 0, 0, null()) };
        if event.is_null() {
            return Err(refused("Windows did not create a sound event"));
        }
        let format = WaveFormatEx { format_tag: 1, channels: 1, samples_per_sec: rate, avg_bytes_per_sec: rate * 2, block_align: 2, bits_per_sample: 16, extra_size: 0 };
        let mut playing = Playing { handle: null_mut(), event, pieces: Vec::new(), next: 0 };
        // SAFETY: a valid format, event and output handle; a failure leaves
        // the handle null.
        let code = unsafe { waveOutOpen(&mut playing.handle, WAVE_MAPPER, &format, event as usize, 0, CALLBACK_EVENT) };
        if code != 0 || playing.handle.is_null() {
            playing.handle = null_mut();
            return Err(refused(&format!("error {code}")));
        }
        for _ in 0..AHEAD / PIECE {
            let mut sound = vec![0i16; (rate / 1000 * PIECE) as usize].into_boxed_slice();
            let mut header = Box::new(WaveHdr {
                data: sound.as_mut_ptr().cast(),
                buffer_length: sound.len() as u32 * 2,
                bytes_recorded: 0,
                user: 0,
                flags: 0,
                loops: 0,
                next: null_mut(),
                reserved: 0,
            });
            // SAFETY: header and sound live until `Drop` has unprepared them.
            let code = unsafe { waveOutPrepareHeader(playing.handle, header.as_mut(), SIZE) };
            if code != 0 {
                return Err(refused(&format!("error {code}")));
            }
            // Free to be filled.
            header.flags |= WHDR_DONE;
            playing.pieces.push((header, sound));
        }
        Ok(playing)
    }
}

impl Speaker for Playing {
    fn play(&mut self, sound: &[f32]) -> Result<(), VoiceError> {
        let most = self.pieces[0].1.len();
        for part in sound.chunks(most) {
            let (header, samples) = &mut self.pieces[self.next];
            let patience = Instant::now() + Duration::from_secs(3);
            // SAFETY: Windows writes the flags from a thread of its own.
            while unsafe { std::ptr::read_volatile(&header.flags) } & WHDR_DONE == 0 {
                if Instant::now() >= patience {
                    return Err(refused("Windows takes no sound"));
                }
                // SAFETY: `event` is a valid auto-reset event until `Drop`.
                unsafe { WaitForSingleObject(self.event, 20) };
            }
            for (to, from) in samples.iter_mut().zip(part) {
                *to = (from.clamp(-1.0, 1.0) * 32767.0) as i16;
            }
            header.buffer_length = part.len() as u32 * 2;
            header.flags &= !WHDR_DONE;
            // SAFETY: the header is prepared and has sounded; its sound stays.
            let code = unsafe { waveOutWrite(self.handle, header.as_mut(), SIZE) };
            if code != 0 {
                header.flags |= WHDR_DONE;
                return Err(refused(&format!("error {code}")));
            }
            self.next = (self.next + 1) % self.pieces.len();
        }
        Ok(())
    }

    fn silence(&mut self) {
        // SAFETY: the device is open; this marks every piece as done.
        unsafe { waveOutReset(self.handle) };
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        // SAFETY: after a reset no piece is in use, so all can be unprepared
        // and freed; the event is ours.
        unsafe {
            if !self.handle.is_null() {
                waveOutReset(self.handle);
                for (header, _) in &mut self.pieces {
                    waveOutUnprepareHeader(self.handle, header.as_mut(), SIZE);
                }
                waveOutClose(self.handle);
            }
            CloseHandle(self.event);
        }
    }
}
