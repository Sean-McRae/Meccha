//! Playing over the PulseAudio protocol (`capture::pulse` speaks it). The
//! server says how many bytes it wants, and gets no more.

use std::time::{Duration, Instant};

use super::super::capture::pulse::{broken, command, Connection, Message, Reader, Writer, FLOAT32, NONE};
use super::super::capture::Env;
use super::{Speaker, VoiceError, AHEAD, PIECE};

/// Full volume; what the person set for Meccha counts all the same.
const FULL: u32 = 0x10000;
/// A server that wants nothing for so long is not playing.
const PATIENCE: Duration = Duration::from_secs(3);

pub struct Playing {
    connection: Connection,
    channel: u32,
    /// Bytes the server still wants.
    wanted: usize,
}

/// The CREATE_PLAYBACK_STREAM request.
fn create(w: Writer, rate: u32) -> Writer {
    let bytes = |ms: u32| rate / 1000 * ms * 4;
    w.spec(FLOAT32, 1, rate)
        .channel_map(&[0])
        .u32(NONE)
        .string(None) // the person's own loudspeaker, also after they change it
        .u32(NONE) // longest buffer
        .bool(false) // start at once
        .u32(bytes(AHEAD))
        .u32(bytes(PIECE)) // begins to sound with the first piece
        .u32(bytes(PIECE)) // asks for that much at a time
        .u32(0) // in step with no other stream
        .volumes(&[FULL])
        .bool(false) // may remap channels
        .bool(false) // may remix channels
        .bool(false) // the format is ours
        .bool(false) // so is the rate
        .bool(false) // and the channels
        .bool(false) // may move to another loudspeaker
        .bool(false) // fixed rate
        .bool(false) // not muted
        .bool(true) // ask the device for this latency
        .properties(&[("media.name", "Voice"), ("media.role", "phone")])
        .bool(false) // the volume is not set by us
        .bool(false) // no early requests
        .bool(false) // nor is muted
        .bool(false)
        .bool(false)
        .bool(false) // relative volume
        .bool(false) // sound, not a stream passed through
        .u8(0) // no other formats
}

impl Playing {
    pub fn open(rate: u32, env: Env) -> Result<Playing, VoiceError> {
        let mut connection = Connection::open_as(env, "audio-volume-high")?;
        let reply = connection.ask(command::CREATE_PLAYBACK_STREAM, |w| create(w, rate))?;
        let mut r = Reader(&reply);
        let mut read = || -> std::io::Result<(u32, u32)> {
            let channel = r.u32()?;
            r.u32()?;
            Ok((channel, r.u32()?))
        };
        let (channel, wanted) = read().map_err(broken)?;
        Ok(Playing { connection, channel, wanted: wanted as usize })
    }

    /// Takes in what the server says, until `until`; true once it said
    /// something.
    fn hear(&mut self, until: Instant) -> Result<bool, VoiceError> {
        let Some(message) = self.connection.next(until).map_err(broken)? else { return Ok(false) };
        let Message::Command(kind, payload) = message else { return Ok(true) };
        let mut r = Reader(&payload);
        match kind {
            command::REQUEST => {
                let mut read = || -> std::io::Result<(u32, u32)> {
                    r.u32()?;
                    Ok((r.u32()?, r.u32()?))
                };
                let (channel, bytes) = read().map_err(broken)?;
                if channel == self.channel {
                    self.wanted += bytes as usize;
                }
            }
            command::PLAYBACK_STREAM_KILLED => return Err(super::refused("the sound server ended it")),
            _ => {}
        }
        Ok(true)
    }
}

impl Speaker for Playing {
    fn play(&mut self, sound: &[f32]) -> Result<(), VoiceError> {
        let bytes: Vec<u8> = sound.iter().flat_map(|s| s.clamp(-1.0, 1.0).to_le_bytes()).collect();
        let mut rest = &bytes[..];
        let mut patience = Instant::now() + PATIENCE;
        // What it said meanwhile.
        while self.hear(Instant::now())? {}
        while !rest.is_empty() {
            let now = rest.len().min(self.wanted / 4 * 4);
            if now == 0 {
                if self.hear(Instant::now() + Duration::from_millis(50))? {
                    patience = Instant::now() + PATIENCE;
                } else if Instant::now() >= patience {
                    return Err(super::refused("the sound server takes no sound"));
                }
                continue;
            }
            self.connection.sound(self.channel, &rest[..now]).map_err(broken)?;
            self.wanted -= now;
            rest = &rest[now..];
        }
        Ok(())
    }

    fn silence(&mut self) {
        let channel = self.channel;
        // The server asks again for what it threw away.
        let _ = self.connection.ask(command::FLUSH_PLAYBACK_STREAM, |w| w.u32(channel));
    }
}
