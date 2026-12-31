//! Playing on macOS: an Audio Queue on the person's own loudspeaker, declared
//! here like the recording in `capture::mac`.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Duration;

use super::{refused, Speaker, VoiceError, AHEAD, PIECE};

type Status = i32;
type Queue = *mut c_void;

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

type Callback = unsafe extern "C" fn(*mut c_void, Queue, *mut Buffer);

#[link(name = "AudioToolbox", kind = "framework")]
extern "C" {
    fn AudioQueueNewOutput(format: *const Format, callback: Callback, user: *mut c_void, run_loop: *const c_void, mode: *const c_void, flags: u32, queue: *mut Queue) -> Status;
    fn AudioQueueAllocateBuffer(queue: Queue, size: u32, buffer: *mut *mut Buffer) -> Status;
    fn AudioQueueEnqueueBuffer(queue: Queue, buffer: *mut Buffer, packet_count: u32, packets: *const c_void) -> Status;
    fn AudioQueueStart(queue: Queue, at: *const c_void) -> Status;
    fn AudioQueueReset(queue: Queue) -> Status;
    fn AudioQueueStop(queue: Queue, immediate: u8) -> Status;
    fn AudioQueueDispose(queue: Queue, immediate: u8) -> Status;
}

/// A buffer that may be filled again. It belongs to the queue.
struct Free(*mut Buffer);

// SAFETY: a buffer is touched by one side at a time: the system until it is
// given back here, then the thread that plays.
unsafe impl Send for Free {}

pub struct Playing {
    queue: Queue,
    free: Receiver<Free>,
    /// Owned here, used by the callback until the queue is disposed of.
    sender: *mut Sender<Free>,
    /// Samples in one buffer.
    piece: usize,
}

/// Runs on a thread of the system once a buffer has sounded.
unsafe extern "C" fn sounded(user: *mut c_void, _: Queue, buffer: *mut Buffer) {
    // SAFETY: `user` is the sender `Playing` frees only after the queue is gone.
    let sender = unsafe { &*user.cast::<Sender<Free>>() };
    let _ = sender.send(Free(buffer));
}

fn check(status: Status) -> Result<(), VoiceError> {
    if status == 0 {
        Ok(())
    } else {
        Err(refused(&format!("error {status}")))
    }
}

impl Playing {
    pub fn open(rate: u32) -> Result<Playing, VoiceError> {
        let format = Format {
            sample_rate: f64::from(rate),
            format: u32::from_be_bytes(*b"lpcm"),
            flags: 1 | 8, // floats, packed
            bytes_per_packet: 4,
            frames_per_packet: 1,
            bytes_per_frame: 4,
            channels: 1,
            bits: 32,
            reserved: 0,
        };
        let (sender, free) = channel();
        let piece = (rate / 1000 * PIECE) as usize;
        let mut playing = Playing { queue: null_mut(), free, sender: Box::into_raw(Box::new(sender)), piece };
        // SAFETY: every pointer is valid for its call; `sender` lives until
        // `Drop` has disposed of the queue, also when a step here fails.
        unsafe {
            check(AudioQueueNewOutput(&format, sounded, playing.sender.cast(), null(), null(), 0, &mut playing.queue))?;
            for _ in 0..AHEAD / PIECE {
                let mut buffer = null_mut();
                check(AudioQueueAllocateBuffer(playing.queue, piece as u32 * 4, &mut buffer))?;
                let sender = &*playing.sender;
                let _ = sender.send(Free(buffer));
            }
            check(AudioQueueStart(playing.queue, null()))?;
        }
        Ok(playing)
    }
}

impl Speaker for Playing {
    fn play(&mut self, sound: &[f32]) -> Result<(), VoiceError> {
        for part in sound.chunks(self.piece) {
            let Ok(Free(buffer)) = self.free.recv_timeout(Duration::from_secs(3)) else {
                return Err(refused("macOS takes no sound"));
            };
            // SAFETY: the buffer is ours until it is enqueued, and holds
            // `piece` samples.
            unsafe {
                std::ptr::copy_nonoverlapping(part.as_ptr(), (*buffer).data.cast::<f32>(), part.len());
                (*buffer).size = part.len() as u32 * 4;
                if let Err(error) = check(AudioQueueEnqueueBuffer(self.queue, buffer, 0, null())) {
                    let sender = &*self.sender;
                    let _ = sender.send(Free(buffer));
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    fn silence(&mut self) {
        // SAFETY: the queue is open; its buffers come back by the callback.
        unsafe {
            AudioQueueStop(self.queue, 1);
            AudioQueueReset(self.queue);
            AudioQueueStart(self.queue, null());
        }
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        // SAFETY: disposing at once ends all callbacks, and only then is the
        // sender they use freed.
        unsafe {
            if !self.queue.is_null() {
                AudioQueueStop(self.queue, 1);
                AudioQueueDispose(self.queue, 1);
            }
            drop(Box::from_raw(self.sender));
        }
    }
}
