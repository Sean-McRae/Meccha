//! Linux: what PulseAudio, or PipeWire in its place, sends to the
//! loudspeakers. The protocol is that of `meccha_voice`'s recorder; here only
//! the monitor of a loudspeaker can be opened, or one program's share of it.

use crate::mix::Mixer;
use crate::who::{heads, means, processes, under, Process};
use crate::{Played, Result, Running, Target, CHANNELS, RATE};
use meccha_voice::capture::pulse::{broken, command, Connection, Message, Reader, SourceInfo, FLOAT32, NONE};
use meccha_voice::capture::Env;
use meccha_voice::{ErrorKind, VoiceError};
use std::collections::HashMap;
use std::io;
use std::time::{Duration, Instant};

/// How long a read waits for the next sound.
const MOMENT: Duration = Duration::from_millis(30);
/// Sound per packet, in milliseconds.
const PACKET: u32 = 10;
/// Streams that play, the default loudspeaker, loudspeakers coming and going.
const WATCH: u32 = 0x0004 | 0x0080 | 0x0001;

/// A source that repeats what a loudspeaker plays. Only this can be opened,
/// and it is made nowhere but in [`Monitor::of`].
#[derive(Clone, Debug, PartialEq, Eq)]
struct Monitor {
    index: u32,
    name: String,
    loudspeaker: u32,
    loudspeaker_name: String,
}

impl Monitor {
    /// `None` for a microphone, a line in, and anything else that listens to
    /// the room.
    fn of(source: &SourceInfo) -> Option<Monitor> {
        let (loudspeaker, loudspeaker_name) = source.monitor.clone()?;
        Some(Monitor { index: source.index, name: source.name.clone(), loudspeaker, loudspeaker_name })
    }
}

/// What one program sends to a loudspeaker.
#[derive(Clone, Debug, PartialEq)]
struct Stream {
    index: u32,
    loudspeaker: u32,
    /// Paused.
    corked: bool,
    names: Vec<String>,
    pid: Option<u32>,
}

impl Stream {
    fn read(r: &mut Reader) -> io::Result<Stream> {
        let index = r.u32()?;
        r.string()?; // what it plays
        r.u32()?; // module
        r.u32()?; // client
        let loudspeaker = r.u32()?;
        r.spec()?;
        r.channel_map()?;
        r.volumes()?;
        r.usec()?;
        r.usec()?;
        r.string()?; // how it is resampled
        r.string()?; // driver
        r.bool()?; // muted
        let about: HashMap<String, String> = r.properties()?.into_iter().collect();
        let corked = r.bool()?;
        r.bool()?;
        r.bool()?;
        r.format()?;
        let names = ["application.name", "application.process.binary", "node.name", "application.id"].iter().filter_map(|k| about.get(*k).filter(|v| !v.is_empty()).cloned()).collect();
        Ok(Stream { index, loudspeaker, corked, names, pid: about.get("application.process.id").and_then(|p| p.parse().ok()) })
    }

    fn name(&self) -> String {
        // Programs built on a browser all call themselves "Chromium".
        let own = self.names.first().cloned().unwrap_or_default();
        match self.names.get(1) {
            Some(file) if means("Chromium", &[&own]) && !file.to_lowercase().contains("chrom") => file.clone(),
            _ => own,
        }
    }
}

fn plain(error: VoiceError) -> String {
    match error.kind {
        ErrorKind::NoSoundSystem => "No sound server is running here, so nothing that plays can be heard. PipeWire (with pipewire-pulse) or PulseAudio has to run".into(),
        ErrorKind::PermissionDenied => "The sound server did not let Meccha hear what is played".into(),
        ErrorKind::NoMicrophone => "The sound server knows no such loudspeaker".into(),
        _ => error.message,
    }
}

fn connect(env: Env) -> Result<Connection> {
    Connection::open_as(env, "audio-speakers").map_err(plain)
}

fn streams(connection: &mut Connection) -> Result<Vec<Stream>> {
    let payload = connection.ask(command::GET_SINK_INPUT_INFO_LIST, |w| w).map_err(plain)?;
    let mut r = Reader(&payload);
    let mut all = Vec::new();
    while !r.0.is_empty() {
        all.push(Stream::read(&mut r).map_err(|e| plain(broken(e)))?);
    }
    Ok(all)
}

fn monitors(connection: &mut Connection) -> Result<Vec<Monitor>> {
    Ok(connection.sources().map_err(plain)?.iter().filter_map(Monitor::of).collect())
}

pub fn running(env: Env) -> Result<Vec<Running>> {
    let all = streams(&mut connect(env)?)?;
    Ok(all.iter().filter(|s| !s.names.is_empty()).map(|s| Running { name: s.name(), pid: s.pid.unwrap_or(0), playing: !s.corked }).collect())
}

/// The streams of one program among `all`.
fn of_program<'a>(target: &Target, all: &'a [Stream], processes: &[Process]) -> Vec<&'a Stream> {
    let heads = target.pid().map(|_| heads(target.name(), target.pid(), processes)).unwrap_or_default();
    all.iter()
        .filter(|s| match s.pid {
            Some(pid) if !heads.is_empty() => under(pid, &heads, processes),
            // Without a process, or from a box where it has another number.
            _ => heads.is_empty() && means(target.name(), &s.names),
        })
        .collect()
}

/// A record stream that is open.
struct Open {
    /// The program's stream it repeats; `None`: all of the loudspeaker.
    of: Option<u32>,
    monitor: Monitor,
    /// Bytes of a sample split between two packets.
    rest: Vec<u8>,
}

pub struct Pulse {
    connection: Connection,
    target: Target,
    mixer: Mixer,
    began: Instant,
    /// By the number the server sends their sound under.
    open: HashMap<u32, Open>,
    /// Streams that stay paused, one for each loudspeaker: no sound ever
    /// comes from them. While one is there the server prepares sound in small
    /// steps. Without it that is up to two seconds at once, and what a new
    /// program plays first is gone before its stream can be repeated.
    steps: HashMap<u32, Monitor>,
    /// Something changed: look again at this time.
    look: Option<Instant>,
}

impl Pulse {
    pub fn open(target: &Target, env: Env) -> Result<Pulse> {
        let mut connection = connect(env)?;
        connection.ask(command::SUBSCRIBE, |w| w.u32(WATCH)).map_err(plain)?;
        let mut pulse = Pulse { connection, target: target.clone(), mixer: Mixer::default(), began: Instant::now(), open: HashMap::new(), steps: HashMap::new(), look: None };
        pulse.look()?;
        if pulse.open.is_empty() && *target == Target::Everything {
            return Err("This computer has no loudspeaker or headphones that Meccha could listen to".into());
        }
        Ok(pulse)
    }

    /// Opens what belongs to the target and is not open yet, closes the rest.
    fn look(&mut self) -> Result<()> {
        self.look = None;
        let monitors = monitors(&mut self.connection)?;
        let wanted: Vec<(Option<u32>, Monitor)> = match &self.target {
            Target::Everything => {
                let default = self.connection.defaults().map_err(plain)?.0;
                let one = monitors.iter().find(|m| Some(&m.loudspeaker_name) == default.as_ref()).or(monitors.first());
                one.map(|m| (None, m.clone())).into_iter().collect()
            }
            program => {
                let all = streams(&mut self.connection)?;
                let processes = if program.pid().is_some() { processes() } else { Vec::new() };
                of_program(program, &all, &processes).into_iter().filter_map(|s| Some((Some(s.index), monitors.iter().find(|m| m.loudspeaker == s.loudspeaker)?.clone()))).collect()
            }
        };
        let gone: Vec<u32> = self.open.iter().filter(|(_, o)| !wanted.iter().any(|(of, m)| *of == o.of && *m == o.monitor)).map(|(channel, _)| *channel).collect();
        for channel in gone {
            self.open.remove(&channel);
            self.mixer.remove(channel as u64);
            // It may have ended by itself.
            let _ = self.connection.ask(command::DELETE_RECORD_STREAM, |w| w.u32(channel));
        }
        if self.target != Target::Everything {
            self.steps.retain(|_, m| monitors.contains(m));
            for monitor in &monitors {
                if !self.steps.values().any(|m| m == monitor) {
                    // Where it cannot be had, a beginning may be missed.
                    if let Ok(channel) = self.repeat(monitor, None, true) {
                        self.steps.insert(channel, monitor.clone());
                    }
                }
            }
        }
        for (of, monitor) in wanted {
            if self.open.values().any(|o| o.of == of && o.monitor == monitor) {
                continue;
            }
            match self.repeat(&monitor, of, false) {
                Ok(channel) => {
                    self.open.insert(channel, Open { of, monitor, rest: Vec::new() });
                }
                // It may have ended just now.
                Err(_) if of.is_some() => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// The one place that opens sound: a monitor's, or of what goes through
    /// it only one program's stream.
    fn repeat(&mut self, monitor: &Monitor, of: Option<u32>, paused: bool) -> Result<u32> {
        let reply = self
            .connection
            .ask(command::CREATE_RECORD_STREAM, |w| {
                w.spec(FLOAT32, CHANNELS as u8, RATE)
                    .channel_map(&[1, 2]) // left, right
                    .u32(NONE)
                    .string(Some(&monitor.name))
                    .u32(NONE) // the longest buffer the server allows
                    .bool(paused)
                    .u32(RATE * CHANNELS as u32 * 4 / 1000 * PACKET)
                    .bool(false) // may remap channels
                    .bool(false) // may remix channels
                    .bool(false) // the format,
                    .bool(false) // the rate
                    .bool(false) // and the channels are ours
                    .bool(true) // never to be moved to another source: that could be a microphone
                    .bool(false) // fixed rate
                    .bool(false) // sound, not peaks
                    .bool(true) // ask for this latency
                    .properties(&[("media.name", "Hearing what is played"), ("media.role", "production"), ("stream.capture.sink", "true")])
                    .u32(of.unwrap_or(NONE))
                    .bool(false)
                    .bool(true) // the loudspeaker may sleep while nothing plays
                    .bool(false)
            })
            .map_err(plain)?;
        let mut r = Reader(&reply);
        let mut read = || -> io::Result<_> {
            let channel = r.u32()?;
            for _ in 0..3 {
                r.u32()?; // stream, buffer size, packet size
            }
            r.spec()?;
            r.channel_map()?;
            Ok((channel, r.u32()?))
        };
        let (channel, source) = read().map_err(|e| plain(broken(e)))?;
        // The server says what it really opened. PipeWire knows no source
        // where one program's stream is repeated.
        if source != monitor.index && !(source == NONE && of.is_some()) {
            let _ = self.connection.ask(command::DELETE_RECORD_STREAM, |w| w.u32(channel));
            return Err(format!("the sound server opened something else than what {} plays, so it was closed again", monitor.loudspeaker_name));
        }
        Ok(channel)
    }

    fn message(&mut self, message: Message) -> Result<()> {
        match message {
            Message::Sound(channel, bytes) => {
                let Some(open) = self.open.get_mut(&channel) else { return Ok(()) };
                open.rest.extend_from_slice(&bytes);
                let whole = open.rest.len() - open.rest.len() % (4 * CHANNELS);
                let sound: Vec<f32> = open.rest[..whole].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
                open.rest.drain(..whole);
                self.mixer.add(channel as u64, RATE, CHANNELS, &sound, self.began.elapsed());
            }
            Message::Command(command::RECORD_STREAM_KILLED, payload) => {
                let mut r = Reader(&payload);
                if let Ok(channel) = r.u32().and_then(|_| r.u32()) {
                    self.open.remove(&channel);
                    self.steps.remove(&channel);
                    self.mixer.remove(channel as u64);
                }
                self.look = Some(Instant::now());
            }
            // Asked not to, but if it happens: not for one more sample.
            Message::Command(command::RECORD_STREAM_MOVED, payload) => {
                let mut r = Reader(&payload);
                if let Ok(channel) = r.u32().and_then(|_| r.u32()) {
                    self.open.remove(&channel);
                    self.steps.remove(&channel);
                    self.mixer.remove(channel as u64);
                    let _ = self.connection.ask(command::DELETE_RECORD_STREAM, |w| w.u32(channel));
                }
                self.look = Some(Instant::now());
            }
            // Changes come in heaps: a moment later one look is enough.
            Message::Command(command::SUBSCRIBE_EVENT, _) => {
                self.look.get_or_insert(Instant::now() + Duration::from_millis(15));
            }
            Message::Command(..) => {}
        }
        Ok(())
    }
}

impl Played for Pulse {
    fn read(&mut self) -> Result<Vec<f32>> {
        let until = Instant::now() + MOMENT;
        loop {
            if self.look.is_some_and(|at| at <= Instant::now()) {
                self.look()?;
            }
            let wait = self.look.map_or(until, |at| at.min(until));
            let message = match self.connection.waiting.pop_front() {
                Some(m) => Some(m),
                None => self.connection.receive(wait).map_err(|e| plain(broken(e)))?,
            };
            match message {
                Some(m) => {
                    self.message(m)?;
                    let sound = self.mixer.take(self.began.elapsed());
                    if !sound.is_empty() {
                        return Ok(sound);
                    }
                }
                None if Instant::now() >= until => return Ok(self.mixer.take(self.began.elapsed())),
                None => {}
            }
        }
    }

    fn open(&self) -> Option<bool> {
        (self.target != Target::Everything).then_some(!self.open.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(index: u32, name: &str, monitor: Option<(u32, String)>) -> SourceInfo {
        SourceInfo { index, name: name.into(), description: name.into(), muted: false, monitor }
    }

    /// The promise of this crate: from a microphone, a line in or a headset
    /// nothing can be made that `repeat` takes.
    #[test]
    fn only_what_a_loudspeaker_plays_can_be_opened() {
        for name in ["alsa_input.pci.analog-stereo", "headset", "line-in", "speaker.monitor"] {
            assert_eq!(Monitor::of(&source(3, name, None)), None, "{name} is no monitor, whatever it is called");
        }
        let monitor = Monitor::of(&source(4, "speaker.monitor", Some((0, "speaker".into())))).unwrap();
        assert_eq!((monitor.index, monitor.loudspeaker), (4, 0));
    }

    fn stream(index: u32, names: &[&str], pid: Option<u32>) -> Stream {
        Stream { index, loudspeaker: 0, corked: false, names: names.iter().map(|n| n.to_string()).collect(), pid }
    }

    #[test]
    fn only_the_program_that_was_asked_for_is_heard() {
        let all = [stream(1, &["Firefox", "firefox-bin"], Some(100)), stream(2, &["Chromium", "discord"], Some(201)), stream(3, &["Google Chrome", "chrome"], Some(301)), stream(4, &["paplay"], None)];
        let process = |pid, parent, name: &str| Process { pid, parent, names: vec![name.into()] };
        let processes = [process(1, 0, "init"), process(100, 1, "firefox"), process(200, 1, "discord"), process(201, 200, "discord"), process(300, 1, "chrome"), process(301, 300, "chrome")];
        let find = |target: Target| -> Vec<u32> { of_program(&target, &all, &processes).iter().map(|s| s.index).collect() };
        let named = |name: &str, pid| Target::Program { name: name.into(), pid };
        assert_eq!(find(named("firefox", None)), [1]);
        assert_eq!(find(named("Discord", None)), [2]);
        assert_eq!(find(named("chrome", None)), [3]);
        assert_eq!(find(named("paplay", None)), [4]);
        assert_eq!(find(Target::Own { name: "Meccha's browser".into(), pid: 300 }), [3], "by its process, with what it started");
        assert!(find(named("vlc", None)).is_empty());
        assert_eq!(all[1].name(), "discord");
    }
}
