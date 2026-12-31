//! The loudspeaker: one interface over the sound systems, the counterpart of
//! `capture`.
//!
//! A [`Speaker`] holds only a moment of sound ahead ([`AHEAD`]), so that it
//! can fall silent at once: what is not yet played is thrown away, not played
//! to its end.

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "linux")]
mod pulse;
#[cfg(target_os = "windows")]
mod windows;

use super::capture::Env;
use super::VoiceError;

/// How much sound waits in the system, in milliseconds.
pub const AHEAD: u32 = 100;
/// Sound is handed on in pieces of this length, in milliseconds.
pub const PIECE: u32 = 20;

/// An open loudspeaker. Dropping it closes it.
pub trait Speaker {
    /// Hands on mono samples, -1 to 1, and waits while [`AHEAD`] is full.
    fn play(&mut self, sound: &[f32]) -> Result<(), VoiceError>;
    /// Silent now: what has not sounded yet is gone.
    fn silence(&mut self);
}

#[cfg(target_os = "linux")]
pub fn open(rate: u32, env: Env) -> Result<Box<dyn Speaker>, VoiceError> {
    Ok(Box::new(pulse::Playing::open(rate, env)?))
}

#[cfg(target_os = "macos")]
pub fn open(rate: u32, _: Env) -> Result<Box<dyn Speaker>, VoiceError> {
    Ok(Box::new(mac::Playing::open(rate)?))
}

#[cfg(target_os = "windows")]
pub fn open(rate: u32, _: Env) -> Result<Box<dyn Speaker>, VoiceError> {
    Ok(Box::new(windows::Playing::open(rate)?))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn open(_: u32, _: Env) -> Result<Box<dyn Speaker>, VoiceError> {
    Err(refused("this system has no sound Meccha knows"))
}

/// The person's own loudspeaker, with the surroundings of this process.
pub fn own(rate: u32) -> Result<Box<dyn Speaker>, VoiceError> {
    open(rate, &super::env::var)
}

fn refused(why: &str) -> VoiceError {
    VoiceError::new(super::ErrorKind::NoSoundSystem, format!("The loudspeaker did not open ({why})"), "Check that another program can play sound, then try again")
}

/// A loudspeaker nobody hears, which takes as long as a real one: for tests.
pub struct Nowhere {
    rate: u32,
    until: std::time::Instant,
}

impl Nowhere {
    pub fn new(rate: u32) -> Nowhere {
        Nowhere { rate, until: std::time::Instant::now() }
    }
}

impl Speaker for Nowhere {
    fn play(&mut self, sound: &[f32]) -> Result<(), VoiceError> {
        let now = std::time::Instant::now();
        self.until = self.until.max(now) + std::time::Duration::from_secs_f64(sound.len() as f64 / f64::from(self.rate));
        let ahead = std::time::Duration::from_millis(u64::from(AHEAD));
        std::thread::sleep((self.until - now).saturating_sub(ahead));
        Ok(())
    }

    fn silence(&mut self) {
        self.until = std::time::Instant::now();
    }
}
