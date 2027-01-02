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

/// Two soft notes that rise: now it listens. Mono at [`READY_RATE`].
pub fn ready() -> Vec<f32> {
    const STEP: usize = READY_RATE as usize / 9;
    const NOTE: usize = READY_RATE as usize / 4;
    let mut sound = vec![0.0; STEP + NOTE];
    for (from, pitch) in [(0, 659.26), (STEP, 987.77)] {
        for (n, sample) in sound[from..from + NOTE].iter_mut().enumerate() {
            let at = n as f32 / READY_RATE as f32;
            // No click where it begins, and none where it ends.
            let loud = (at / 0.006).min(1.0) * (-at * 14.0).exp() * (1.0 - n as f32 / NOTE as f32);
            *sample += 0.13 * loud * (std::f32::consts::TAU * pitch * at).sin();
        }
    }
    sound
}

pub const READY_RATE: u32 = 48_000;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ready_sound_is_short_and_soft_and_makes_no_click() {
        let sound = ready();
        let loud = sound.iter().fold(0.0_f32, |most, s| most.max(s.abs()));
        assert!(sound.len() < READY_RATE as usize * 2 / 5 && (0.05..0.25).contains(&loud), "{} samples, {loud}", sound.len());
        assert!(sound[0].abs() < 0.001 && sound[sound.len() - 1].abs() < 0.001);
    }
}
