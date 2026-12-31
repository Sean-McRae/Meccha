//! Recording: one interface over the sound systems Meccha can speak to.
//!
//! - Linux and WSL: the PulseAudio protocol over its socket (`pulse.rs`),
//!   which PipeWire also serves. Plain Rust, so the static musl build works
//!   too, where a sound library could not be loaded.
//! - macOS: Audio Queue Services (`mac.rs`).
//! - Windows: the WinMM waveIn interface (`windows.rs`).
//!
//! A [`Source`] is open from [`open`] until it is dropped, and the system
//! closes it when the process dies, however it dies.

pub mod echo;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "linux")]
pub mod pulse;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(all(test, target_os = "linux"))]
pub mod fake_server;

use super::error::{ErrorKind, VoiceError};
use super::Microphone;

/// What a microphone delivered.
#[derive(Clone, Debug, PartialEq)]
pub enum Heard {
    /// Interleaved samples, -1 to 1, at [`Source::rate`].
    Sound(Vec<f32>),
    /// Nothing within a short wait.
    Nothing,
    Muted(bool),
    /// The system moved the recording to another microphone.
    Moved(String),
    /// The system paused the microphone, or let it go on.
    Paused(bool),
}

pub trait Source {
    /// The device's own rate, so nothing is resampled before Meccha does it.
    fn rate(&self) -> u32;
    fn channels(&self) -> usize;
    /// The name to show.
    fn name(&self) -> &str;
    /// Waits a moment for the next thing. An error means the microphone is gone.
    fn read(&mut self) -> Result<Heard, VoiceError>;
}

/// The person's own environment, read before any project settings applied.
pub type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

#[cfg(target_os = "linux")]
pub fn list(env: Env) -> Result<Vec<Microphone>, VoiceError> {
    pulse::list(env)
}

#[cfg(target_os = "linux")]
pub fn open(id: Option<&str>, env: Env) -> Result<Box<dyn Source>, VoiceError> {
    Ok(Box::new(pulse::Recording::open(id, env)?))
}

#[cfg(target_os = "macos")]
pub fn list(_: Env) -> Result<Vec<Microphone>, VoiceError> {
    mac::list()
}

#[cfg(target_os = "macos")]
pub fn open(id: Option<&str>, _: Env) -> Result<Box<dyn Source>, VoiceError> {
    Ok(Box::new(mac::Recording::open(id)?))
}

#[cfg(target_os = "windows")]
pub fn list(_: Env) -> Result<Vec<Microphone>, VoiceError> {
    windows::list()
}

#[cfg(target_os = "windows")]
pub fn open(id: Option<&str>, _: Env) -> Result<Box<dyn Source>, VoiceError> {
    Ok(Box::new(windows::Recording::open(id)?))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn unsupported() -> VoiceError {
    VoiceError::new(ErrorKind::NoSoundSystem, "Voice does not work on this system yet", "Use Meccha on Linux, WSL, macOS or Windows to dictate")
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn list(_: Env) -> Result<Vec<Microphone>, VoiceError> {
    Err(unsupported())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn open(_: Option<&str>, _: Env) -> Result<Box<dyn Source>, VoiceError> {
    Err(unsupported())
}

/// The person asked for a microphone that is not there.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn gone(id: &str, others: &[Microphone]) -> VoiceError {
    let fix = if others.is_empty() {
        "Connect it and try again".to_string()
    } else {
        format!("Connect it, or choose another: {}", others.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", "))
    };
    VoiceError::new(ErrorKind::MicrophoneGone, format!("The microphone {id} is not connected"), fix)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn none_found() -> VoiceError {
    VoiceError::new(ErrorKind::NoMicrophone, "No microphone was found", "Connect one, then try again")
}
