//! Voice errors: what happened, and what the person can do about it.

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// This machine or build has no way to record sound.
    NoSoundSystem,
    NoMicrophone,
    /// The system refused access to the microphone.
    PermissionDenied,
    /// The chosen microphone is not there.
    MicrophoneGone,
    /// The model has not been downloaded.
    ModelMissing,
    /// The model's files do not match their checksums.
    ModelDamaged,
    Download,
    /// No room on the disk, or not enough memory.
    NoRoom,
    /// The person's own transcription server failed.
    Server,
    Settings,
    Internal,
}

/// `message` says what happened and `fix` what to do next; show both.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceError {
    pub kind: ErrorKind,
    pub message: String,
    pub fix: String,
}

impl VoiceError {
    pub fn new(kind: ErrorKind, message: impl Into<String>, fix: impl Into<String>) -> VoiceError {
        VoiceError { kind, message: message.into(), fix: fix.into() }
    }
}

impl fmt::Display for VoiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} · {}", self.message, self.fix)
    }
}

impl std::error::Error for VoiceError {}
