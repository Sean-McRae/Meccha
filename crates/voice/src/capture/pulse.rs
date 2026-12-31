//! A recording client for the PulseAudio native protocol, enough to list
//! microphones and record from one; `crates/ears` speaks it too, to hear what
//! loudspeakers play. PipeWire's `pipewire-pulse` and WSLg
//! serve the same protocol.
//!
//! A packet is a 20-byte header (length, channel, offset, flags; big-endian)
//! and a payload. On the control channel the payload is a command: tagged
//! values, first the command number and a request number that its reply
//! repeats. On other channels it is sound.
//!
//! We speak version 21: old enough that every server accepts it, new enough
//! for the device's own rate and for ports.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::os::fd::AsRawFd as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::{gone, none_found, Env, ErrorKind, Heard, Microphone, Source, VoiceError};

pub const VERSION: u32 = 21;
pub const CONTROL: u32 = u32::MAX;
pub const NONE: u32 = u32::MAX;
/// 32-bit floats, little-endian.
pub const FLOAT32: u8 = 5;
/// The largest packet worth believing.
const MAX_PACKET: usize = 16 << 20;
const COOKIE: usize = 256;
/// How long the server may take to answer.
const PATIENCE: Duration = Duration::from_secs(5);
/// How long `read` waits before it says `Nothing`.
const MOMENT: Duration = Duration::from_millis(50);
/// Sound per packet: short, for a smooth waveform.
const PACKET_MS: u32 = 20;

pub mod command {
    pub const ERROR: u32 = 0;
    pub const REPLY: u32 = 2;
    pub const CREATE_PLAYBACK_STREAM: u32 = 3;
    pub const CREATE_RECORD_STREAM: u32 = 5;
    pub const AUTH: u32 = 8;
    pub const SET_CLIENT_NAME: u32 = 9;
    pub const GET_SERVER_INFO: u32 = 20;
    pub const GET_SOURCE_INFO: u32 = 23;
    pub const GET_SOURCE_INFO_LIST: u32 = 24;
    pub const DELETE_RECORD_STREAM: u32 = 6;
    pub const GET_SINK_INPUT_INFO_LIST: u32 = 30;
    pub const SUBSCRIBE: u32 = 35;
    pub const FLUSH_PLAYBACK_STREAM: u32 = 42;
    /// The server wants sound to play.
    pub const REQUEST: u32 = 61;
    pub const PLAYBACK_STREAM_KILLED: u32 = 64;
    pub const RECORD_STREAM_KILLED: u32 = 65;
    pub const SUBSCRIBE_EVENT: u32 = 66;
    pub const RECORD_STREAM_SUSPENDED: u32 = 77;
    pub const RECORD_STREAM_MOVED: u32 = 79;
}

/// Changes of sources, in SUBSCRIBE.
const WATCH_SOURCES: u32 = 2;

// ── Tagged values ───────────────────────────────────────────────────────

#[derive(Default)]
pub struct Writer(pub Vec<u8>);

impl Writer {
    pub fn command(command: u32, request: u32) -> Writer {
        Writer::default().u32(command).u32(request)
    }

    fn tag(mut self, tag: u8, bytes: &[u8]) -> Writer {
        self.0.push(tag);
        self.0.extend_from_slice(bytes);
        self
    }

    pub fn u32(self, value: u32) -> Writer {
        self.tag(b'L', &value.to_be_bytes())
    }

    #[cfg(test)]
    pub fn usec(self, value: u64) -> Writer {
        self.tag(b'U', &value.to_be_bytes())
    }

    pub fn u8(self, value: u8) -> Writer {
        self.tag(b'B', &[value])
    }

    pub fn bool(self, value: bool) -> Writer {
        self.tag(if value { b'1' } else { b'0' }, &[])
    }

    pub fn string(self, value: Option<&str>) -> Writer {
        match value {
            None => self.tag(b'N', &[]),
            Some(value) => {
                let mut w = self.tag(b't', value.as_bytes());
                w.0.push(0);
                w
            }
        }
    }

    pub fn bytes(self, value: &[u8]) -> Writer {
        let mut w = self.tag(b'x', &(value.len() as u32).to_be_bytes());
        w.0.extend_from_slice(value);
        w
    }

    pub fn spec(self, format: u8, channels: u8, rate: u32) -> Writer {
        let mut w = self.tag(b'a', &[format, channels]);
        w.0.extend_from_slice(&rate.to_be_bytes());
        w
    }

    pub fn channel_map(self, positions: &[u8]) -> Writer {
        let mut w = self.tag(b'm', &[positions.len() as u8]);
        w.0.extend_from_slice(positions);
        w
    }

    pub fn properties(self, values: &[(&str, &str)]) -> Writer {
        let mut w = self.tag(b'P', &[]);
        for (key, value) in values {
            let bytes = [value.as_bytes(), &[0]].concat();
            w = w.string(Some(key)).u32(bytes.len() as u32).bytes(&bytes);
        }
        w.string(None)
    }

    #[cfg(test)]
    pub fn volume(self, value: u32) -> Writer {
        self.tag(b'V', &value.to_be_bytes())
    }

    pub fn volumes(self, values: &[u32]) -> Writer {
        let mut w = self.tag(b'v', &[values.len() as u8]);
        values.iter().for_each(|v| w.0.extend_from_slice(&v.to_be_bytes()));
        w
    }
}

fn malformed(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("the sound server sent {what} that Meccha cannot read"))
}

pub struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if self.0.len() < n {
            return Err(malformed("a short message"));
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }

    fn tag(&mut self, want: u8) -> io::Result<()> {
        match self.take(1)?[0] {
            tag if tag == want => Ok(()),
            _ => Err(malformed("an unexpected value")),
        }
    }

    fn raw_u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap_or_default()))
    }

    pub fn u32(&mut self) -> io::Result<u32> {
        self.tag(b'L')?;
        self.raw_u32()
    }

    pub fn bool(&mut self) -> io::Result<bool> {
        match self.take(1)?[0] {
            b'1' => Ok(true),
            b'0' => Ok(false),
            _ => Err(malformed("an unexpected value")),
        }
    }

    pub fn string(&mut self) -> io::Result<Option<String>> {
        match self.take(1)?[0] {
            b'N' => Ok(None),
            b't' => {
                let end = self.0.iter().position(|b| *b == 0).ok_or_else(|| malformed("an endless text"))?;
                let text = String::from_utf8_lossy(self.take(end)?).into_owned();
                self.take(1)?;
                Ok(Some(text))
            }
            _ => Err(malformed("an unexpected value")),
        }
    }

    pub fn bytes(&mut self) -> io::Result<&'a [u8]> {
        self.tag(b'x')?;
        let n = self.raw_u32()? as usize;
        self.take(n)
    }

    /// Format, channels and rate.
    pub fn spec(&mut self) -> io::Result<(u8, u8, u32)> {
        self.tag(b'a')?;
        let head = self.take(2)?;
        Ok((head[0], head[1], self.raw_u32()?))
    }

    pub fn channel_map(&mut self) -> io::Result<&'a [u8]> {
        self.tag(b'm')?;
        let n = self.take(1)?[0] as usize;
        self.take(n)
    }

    /// The kind of sound a stream carries, with its details left out.
    pub fn format(&mut self) -> io::Result<()> {
        self.tag(b'f')?;
        self.tag(b'B')?;
        self.take(1)?;
        self.properties()?;
        Ok(())
    }

    pub fn usec(&mut self) -> io::Result<u64> {
        self.tag(b'U')?;
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap_or_default()))
    }

    pub fn volumes(&mut self) -> io::Result<Vec<u32>> {
        self.tag(b'v')?;
        let n = self.take(1)?[0];
        (0..n).map(|_| self.raw_u32()).collect()
    }

    fn volume(&mut self) -> io::Result<u32> {
        self.tag(b'V')?;
        self.raw_u32()
    }

    pub fn properties(&mut self) -> io::Result<Vec<(String, String)>> {
        self.tag(b'P')?;
        let mut all = Vec::new();
        while let Some(key) = self.string()? {
            self.u32()?;
            let value = self.bytes()?;
            all.push((key, String::from_utf8_lossy(value).trim_end_matches('\0').to_string()));
        }
        Ok(all)
    }
}

// ── The connection ──────────────────────────────────────────────────────

pub(crate) fn header(channel: u32, len: usize) -> [u8; 20] {
    let mut head = [0; 20];
    head[..4].copy_from_slice(&(len as u32).to_be_bytes());
    head[4..8].copy_from_slice(&channel.to_be_bytes());
    head
}

/// Splits a byte stream into packets.
#[derive(Default)]
pub(crate) struct Packets {
    bytes: Vec<u8>,
}

impl Packets {
    pub fn push(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    /// The next whole packet: its channel and payload.
    pub fn next(&mut self) -> io::Result<Option<(u32, Vec<u8>)>> {
        let word = |at: usize| u32::from_be_bytes(self.bytes[at..at + 4].try_into().unwrap_or_default());
        if self.bytes.len() < 20 {
            return Ok(None);
        }
        let (len, channel) = (word(0) as usize, word(4));
        if len > MAX_PACKET {
            return Err(malformed("a message"));
        }
        if self.bytes.len() < 20 + len {
            return Ok(None);
        }
        let payload = self.bytes[20..20 + len].to_vec();
        self.bytes.drain(..20 + len);
        Ok(Some((channel, payload)))
    }
}

enum Socket {
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl Socket {
    fn set_timeout(&self, time: Duration) -> io::Result<()> {
        let time = Some(time.max(Duration::from_millis(1)));
        match self {
            Socket::Unix(s) => s.set_read_timeout(time).and(s.set_write_timeout(Some(PATIENCE))),
            Socket::Tcp(s) => s.set_read_timeout(time).and(s.set_write_timeout(Some(PATIENCE))),
        }
    }

    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Socket::Unix(s) => s.read(buffer),
            Socket::Tcp(s) => s.read(buffer),
        }
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        match self {
            Socket::Unix(s) => s.write_all(bytes),
            Socket::Tcp(s) => s.write_all(bytes),
        }
    }
}

/// Something the server sent that is not the answer to a request.
pub enum Message {
    /// The stream it belongs to, and the sound.
    Sound(u32, Vec<u8>),
    Command(u32, Vec<u8>),
}

pub struct Connection {
    socket: Socket,
    packets: Packets,
    requests: u32,
    /// Arrived while waiting for an answer.
    pub waiting: VecDeque<Message>,
}

/// Where the server may be, in the order to try, from the person's own
/// environment (never from a project's settings).
fn addresses(env: Env) -> Vec<String> {
    if let Some(servers) = env("PULSE_SERVER").filter(|s| !s.trim().is_empty()) {
        // "{machine-id}unix:/path tcp:host:port": the machine prefix is a hint.
        return servers.split_whitespace().map(|s| s.rsplit_once('}').map_or(s, |(_, rest)| rest).to_string()).collect();
    }
    let runtime = env("XDG_RUNTIME_DIR").map(PathBuf::from);
    // SAFETY: getuid has no preconditions.
    let own = PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() }));
    let mut paths: Vec<PathBuf> = runtime.into_iter().chain([own]).map(|dir| dir.join("pulse/native")).collect();
    paths.push("/var/run/pulse/native".into());
    paths.push("/mnt/wslg/PulseServer".into());
    paths.dedup();
    paths.iter().map(|p| format!("unix:{}", p.display())).collect()
}

fn connect(address: &str) -> io::Result<Socket> {
    let path = address.strip_prefix("unix:").or_else(|| address.starts_with('/').then_some(address));
    if let Some(path) = path {
        let socket = UnixStream::connect(path)?;
        let on: libc::c_int = 1;
        // The server knows us by the user id the kernel attaches to messages.
        // SAFETY: a valid descriptor, and a pointer to an int of the size given.
        unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PASSCRED,
                (&on as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
        return Ok(Socket::Unix(socket));
    }
    let host = ["tcp4:", "tcp6:", "tcp:"].iter().find_map(|p| address.strip_prefix(p)).unwrap_or(address);
    let has_port = host.rsplit_once(':').is_some_and(|(name, port)| port.parse::<u16>().is_ok() && (!name.contains(':') || name.ends_with(']')));
    let target = if has_port { host.to_string() } else { format!("{host}:4713") };
    use std::net::ToSocketAddrs as _;
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no address");
    for address in target.to_socket_addrs()? {
        match TcpStream::connect_timeout(&address, PATIENCE) {
            Ok(socket) => {
                let _ = socket.set_nodelay(true);
                return Ok(Socket::Tcp(socket));
            }
            Err(err) => last = err,
        }
    }
    Err(last)
}

fn cookie(env: Env) -> [u8; COOKIE] {
    let home = env("HOME").map(PathBuf::from).unwrap_or_default();
    let config = env("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
    let files = [env("PULSE_COOKIE").map(PathBuf::from), Some(config.join("pulse/cookie")), Some(home.join(".pulse-cookie"))];
    let read = |path: &Path| <[u8; COOKIE]>::try_from(std::fs::read(path).ok()?).ok();
    files.iter().flatten().find_map(|path| read(path)).unwrap_or([0; COOKIE])
}

fn no_server(env: Env) -> VoiceError {
    let remote = env("SSH_CONNECTION").is_some();
    let (message, fix) = if remote {
        ("Meccha runs on another machine and cannot reach your microphone", "Run Meccha on the machine the microphone is connected to")
    } else {
        ("No sound server is running, so Meccha cannot record", "Start PipeWire (with pipewire-pulse) or PulseAudio; on WSL, run `wsl --update` and restart WSL")
    };
    VoiceError::new(ErrorKind::NoSoundSystem, message, fix)
}

pub fn broken(err: io::Error) -> VoiceError {
    VoiceError::new(ErrorKind::MicrophoneGone, format!("The sound server stopped answering ({err})"), "Check that sound works on this machine, then start voice again")
}

/// PulseAudio's error numbers that mean something to a person.
fn refused(code: u32) -> VoiceError {
    match code {
        1 => VoiceError::new(ErrorKind::PermissionDenied, "The system refused access to the microphone", "Allow it in the system's privacy settings, then try again"),
        5 => none_found(),
        code => VoiceError::new(ErrorKind::Internal, format!("The sound server refused to record (error {code})"), "Check that recording works in another program, then try again"),
    }
}

impl Connection {
    fn open(env: Env) -> Result<Connection, VoiceError> {
        Connection::open_as(env, "audio-input-microphone")
    }

    /// `icon`: what the desktop shows beside our name.
    pub fn open_as(env: Env, icon: &str) -> Result<Connection, VoiceError> {
        let socket = addresses(env).iter().find_map(|a| connect(a).ok()).ok_or_else(|| no_server(env))?;
        let mut connection = Connection { socket, packets: Packets::default(), requests: 0, waiting: VecDeque::new() };
        connection.ask(command::AUTH, |w| w.u32(VERSION).bytes(&cookie(env)))?;
        connection.ask(command::SET_CLIENT_NAME, |w| {
            w.properties(&[("application.name", "Meccha"), ("application.icon_name", icon)])
        })?;
        Ok(connection)
    }

    fn send(&mut self, command: u32, body: impl FnOnce(Writer) -> Writer) -> io::Result<u32> {
        self.requests += 1;
        let payload = body(Writer::command(command, self.requests)).0;
        let packet = [&header(CONTROL, payload.len())[..], &payload].concat();
        self.socket.write_all(&packet)?;
        Ok(self.requests)
    }

    /// The next packet, or `None` when `until` has passed.
    pub fn receive(&mut self, until: Instant) -> io::Result<Option<Message>> {
        loop {
            if let Some((channel, payload)) = self.packets.next()? {
                if channel != CONTROL {
                    return Ok(Some(Message::Sound(channel, payload)));
                }
                let command = Reader(&payload).u32()?;
                return Ok(Some(Message::Command(command, payload[5..].to_vec())));
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            self.socket.set_timeout(left)?;
            let mut buffer = [0; 1 << 16];
            match self.socket.read(&mut buffer) {
                Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "it closed the connection")),
                Ok(n) => self.packets.push(&buffer[..n]),
                Err(err) if matches!(err.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => return Err(err),
            }
        }
    }

    /// The next thing it said, also what came while an answer was awaited.
    pub fn next(&mut self, until: Instant) -> io::Result<Option<Message>> {
        match self.waiting.pop_front() {
            Some(message) => Ok(Some(message)),
            None => self.receive(until),
        }
    }

    /// Sound for a stream of ours that plays.
    pub fn sound(&mut self, channel: u32, bytes: &[u8]) -> io::Result<()> {
        self.socket.write_all(&[&header(channel, bytes.len())[..], bytes].concat())
    }

    /// Sends a request and waits for its answer (without the request number).
    pub fn ask(&mut self, command: u32, body: impl FnOnce(Writer) -> Writer) -> Result<Vec<u8>, VoiceError> {
        let request = self.send(command, body).map_err(broken)?;
        let until = Instant::now() + PATIENCE;
        loop {
            match self.receive(until).map_err(broken)? {
                None => return Err(broken(io::ErrorKind::TimedOut.into())),
                Some(Message::Command(kind @ (command::REPLY | command::ERROR), payload)) => {
                    let mut reader = Reader(&payload);
                    if reader.u32().map_err(broken)? != request {
                        continue;
                    }
                    if kind == command::ERROR {
                        return Err(refused(reader.u32().map_err(broken)?));
                    }
                    return Ok(reader.0.to_vec());
                }
                Some(other) => self.waiting.push_back(other),
            }
        }
    }

    pub fn sources(&mut self) -> Result<Vec<SourceInfo>, VoiceError> {
        let payload = self.ask(command::GET_SOURCE_INFO_LIST, |w| w)?;
        let mut reader = Reader(&payload);
        let mut all = Vec::new();
        while !reader.0.is_empty() {
            all.push(SourceInfo::read(&mut reader).map_err(broken)?);
        }
        Ok(all)
    }

    fn default_source(&mut self) -> Result<Option<String>, VoiceError> {
        Ok(self.defaults()?.1)
    }

    /// The names of the loudspeaker and the microphone in use.
    pub fn defaults(&mut self) -> Result<(Option<String>, Option<String>), VoiceError> {
        let payload = self.ask(command::GET_SERVER_INFO, |w| w)?;
        let mut r = Reader(&payload);
        let mut read = || {
            for _ in 0..4 {
                r.string()?; // server, version, user, host
            }
            r.spec()?;
            Ok((r.string()?, r.string()?))
        };
        read().map_err(broken)
    }
}

pub struct SourceInfo {
    pub index: u32,
    pub name: String,
    pub description: String,
    pub muted: bool,
    /// Records what this loudspeaker plays: its number and name. A microphone
    /// has none.
    pub monitor: Option<(u32, String)>,
}

impl SourceInfo {
    fn read(r: &mut Reader) -> io::Result<SourceInfo> {
        let index = r.u32()?;
        let name = r.string()?.unwrap_or_default();
        let description = r.string()?.unwrap_or_else(|| name.clone());
        r.spec()?;
        r.channel_map()?;
        r.u32()?; // module
        let silent = r.volumes()?.iter().all(|v| *v == 0);
        let muted = r.bool()? || silent;
        let loudspeaker = (r.u32()?, r.string()?.unwrap_or_default());
        let monitor = Some(loudspeaker).filter(|(index, _)| *index != NONE);
        r.usec()?;
        r.string()?; // driver
        r.u32()?; // flags
        r.properties()?;
        r.usec()?;
        r.volume()?;
        r.u32()?; // state
        r.u32()?; // volume steps
        r.u32()?; // card
        for _ in 0..r.u32()? {
            r.string()?;
            r.string()?;
            r.u32()?;
        }
        r.string()?; // port in use
        // PipeWire tells the formats too, which PulseAudio does only from the
        // next version of the protocol on.
        if r.0.first() == Some(&b'B') {
            r.take(1)?;
            for _ in 0..r.take(1)?[0] {
                r.format()?;
            }
        }
        Ok(SourceInfo { index, name, description, muted, monitor })
    }
}

/// The microphones the server knows; loudspeaker monitors are left out.
pub fn list(env: Env) -> Result<Vec<Microphone>, VoiceError> {
    let mut connection = Connection::open(env)?;
    let default = connection.default_source()?;
    let sources = connection.sources()?;
    Ok(microphones(&sources, default.as_deref()))
}

fn microphones(sources: &[SourceInfo], default: Option<&str>) -> Vec<Microphone> {
    let microphone = |s: &SourceInfo| Microphone {
        id: s.name.clone(),
        name: s.description.clone(),
        is_default: Some(s.name.as_str()) == default,
        muted: s.muted,
    };
    sources.iter().filter(|s| s.monitor.is_none()).map(microphone).collect()
}

/// An open microphone.
pub struct Recording {
    connection: Connection,
    rate: u32,
    channels: usize,
    source: u32,
    name: String,
    muted: bool,
    /// Bytes of a frame split between two packets.
    rest: Vec<u8>,
    /// The request whose answer tells the source's state, after a change.
    checking: Option<u32>,
    /// Moved to another microphone whose name is not known yet.
    moved: bool,
    pending: VecDeque<Heard>,
}

impl Recording {
    pub fn open(id: Option<&str>, env: Env) -> Result<Recording, VoiceError> {
        let mut connection = Connection::open(env)?;
        let default = connection.default_source()?;
        let sources = connection.sources()?;
        let microphones = microphones(&sources, default.as_deref());
        // With no choice made the server picks, and may be set to a source
        // that is not a microphone; then the first microphone is better.
        let wanted = match id {
            Some(id) => microphones.iter().find(|m| m.id == id).ok_or_else(|| gone(id, &microphones))?,
            None => microphones.iter().find(|m| m.is_default).or(microphones.first()).ok_or_else(none_found)?,
        };
        connection.ask(command::SUBSCRIBE, |w| w.u32(WATCH_SOURCES))?;
        let bytes_per_packet = 48_000 * 4 / 1000 * PACKET_MS;
        let reply = connection.ask(command::CREATE_RECORD_STREAM, |w| {
            w.spec(FLOAT32, 1, 48_000)
                .channel_map(&[0])
                .u32(NONE)
                .string(Some(&wanted.id))
                .u32(NONE) // the longest buffer the server allows: a busy machine loses nothing
                .bool(false) // start at once
                .u32(bytes_per_packet)
                .bool(false) // may remap channels
                .bool(false) // may remix channels
                .bool(false) // the format is ours
                .bool(true) // the rate is the device's
                .bool(true) // so are the channels
                .bool(false) // may move to another microphone
                .bool(false) // fixed rate
                .bool(false) // sound, not peaks
                .bool(true) // ask the device for this latency
                .properties(&[("media.name", "Voice input"), ("media.role", "phone")])
                .u32(NONE)
                .bool(false) // early requests are for playback
                .bool(false) // recording keeps the device awake
                .bool(false) // a suspended device is reported, not an error
        })?;
        let mut r = Reader(&reply);
        let mut read = || -> io::Result<_> {
            for _ in 0..4 {
                r.u32()?; // channel, stream, buffer size, packet size
            }
            let spec = r.spec()?;
            r.channel_map()?;
            Ok((spec, r.u32()?))
        };
        let ((format, channels, rate), source) = read().map_err(broken)?;
        if format != FLOAT32 || channels == 0 || rate == 0 {
            return Err(broken(malformed("a sound format")));
        }
        let info = sources.iter().find(|s| s.index == source);
        Ok(Recording {
            rate,
            channels: channels as usize,
            source,
            name: info.map_or_else(|| wanted.name.clone(), |s| s.description.clone()),
            muted: false,
            rest: Vec::new(),
            checking: None,
            moved: false,
            pending: info.filter(|s| s.muted).map(|_| Heard::Muted(true)).into_iter().collect(),
            connection,
        })
    }

    fn sound(&mut self, bytes: &[u8]) -> Heard {
        self.rest.extend_from_slice(bytes);
        let whole = self.rest.len() - self.rest.len() % (4 * self.channels);
        let sound = self.rest[..whole].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        self.rest.drain(..whole);
        Heard::Sound(sound)
    }

    fn command(&mut self, command: u32, payload: &[u8]) -> io::Result<Option<Heard>> {
        let mut r = Reader(payload);
        let request = r.u32()?;
        Ok(match command {
            command::RECORD_STREAM_KILLED => {
                return Err(io::Error::new(io::ErrorKind::NotConnected, "it ended the recording"));
            }
            command::RECORD_STREAM_SUSPENDED => {
                r.u32()?;
                Some(Heard::Paused(r.bool()?))
            }
            command::RECORD_STREAM_MOVED => {
                r.u32()?;
                self.source = r.u32()?;
                self.moved = true;
                self.check()?;
                None
            }
            command::SUBSCRIBE_EVENT => {
                r.u32()?;
                if r.u32()? == self.source {
                    self.check()?;
                }
                None
            }
            command::REPLY if self.checking == Some(request) => {
                self.checking = None;
                let info = SourceInfo::read(&mut r)?;
                if info.muted != self.muted {
                    self.muted = info.muted;
                    self.pending.push_back(Heard::Muted(info.muted));
                }
                self.name = info.description;
                std::mem::take(&mut self.moved).then(|| Heard::Moved(self.name.clone()))
            }
            _ => None,
        })
    }

    /// Asks what the source looks like now; `read` picks up the answer.
    fn check(&mut self) -> io::Result<()> {
        let source = self.source;
        self.checking = Some(self.connection.send(command::GET_SOURCE_INFO, |w| w.u32(source).string(None))?);
        Ok(())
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
        let until = Instant::now() + MOMENT;
        loop {
            if let Some(heard) = self.pending.pop_front() {
                if let Heard::Muted(muted) = heard {
                    self.muted = muted;
                }
                return Ok(heard);
            }
            let message = match self.connection.waiting.pop_front() {
                Some(message) => Some(message),
                None => self.connection.receive(until).map_err(broken)?,
            };
            match message {
                None => return Ok(Heard::Nothing),
                Some(Message::Sound(_, bytes)) => return Ok(self.sound(&bytes)),
                Some(Message::Command(command, payload)) => {
                    if let Some(heard) = self.command(command, &payload).map_err(broken)? {
                        return Ok(heard);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::fake_server::{Act, FakeServer};
    use super::*;

    fn ramp(n: usize) -> Vec<f32> {
        (0..n).map(|i| (i % 1000) as f32 / 1000.0).collect()
    }

    /// Everything a recording delivers until it is quiet or ends.
    fn all(recording: &mut Recording) -> (Vec<f32>, Vec<Heard>, Option<VoiceError>) {
        let (mut sound, mut other, mut quiet) = (Vec::new(), Vec::new(), 0);
        while quiet < 4 {
            match recording.read() {
                Ok(Heard::Sound(s)) => {
                    sound.extend(s);
                    quiet = 0;
                }
                Ok(Heard::Nothing) => quiet += 1,
                Ok(heard) => other.push(heard),
                Err(err) => return (sound, other, Some(err)),
            }
        }
        (sound, other, None)
    }

    #[test]
    fn lists_microphones_but_not_loudspeaker_monitors() {
        let server = FakeServer::default().start();
        let found = list(&server.env()).unwrap();
        let names: Vec<_> = found.iter().map(|m| (m.id.as_str(), m.name.as_str(), m.is_default)).collect();
        assert_eq!(names, [("built-in", "Built-in Microphone", true), ("headset", "USB Headset", false)]);
        assert!(!server.recording.load(std::sync::atomic::Ordering::SeqCst), "listing opened a microphone");
    }

    #[test]
    fn records_every_sample_at_the_devices_own_rate_and_channels() {
        let sound = ramp(44_100 * 2);
        let server = FakeServer { rate: 44_100, channels: 2, acts: vec![Act::Play(sound.clone())], ..Default::default() }.start();
        let mut recording = Recording::open(None, &server.env()).unwrap();
        assert_eq!((recording.rate(), recording.channels(), recording.name()), (44_100, 2, "Built-in Microphone"));
        let (got, other, error) = all(&mut recording);
        assert_eq!((got == sound, other, error), (true, vec![], None));
        assert!(server.recording.load(std::sync::atomic::Ordering::SeqCst));
        drop(recording);
        let until = Instant::now() + PATIENCE;
        while server.recording.load(std::sync::atomic::Ordering::SeqCst) {
            assert!(Instant::now() < until, "the microphone stayed open");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn reports_mute_pause_and_a_change_of_microphone_without_losing_sound() {
        let part = ramp(4800);
        let play = || Act::Play(part.clone());
        let acts = vec![play(), Act::Mute(true), play(), Act::Mute(false), Act::Suspend(true), Act::Suspend(false), play(), Act::MoveTo(2), play()];
        let server = FakeServer { acts, ..Default::default() }.start();
        let mut recording = Recording::open(None, &server.env()).unwrap();
        let (got, other, error) = all(&mut recording);
        assert_eq!((got.len(), error), (4 * 4800, None));
        assert_eq!(
            other.iter().filter(|h| !matches!(h, Heard::Muted(_))).cloned().collect::<Vec<_>>(),
            [Heard::Paused(true), Heard::Paused(false), Heard::Moved("USB Headset".into())]
        );
        assert_eq!(recording.name(), "USB Headset");
    }

    #[test]
    fn a_muted_microphone_is_reported_from_the_start() {
        let mut server = FakeServer::default();
        server.devices[1].muted = true;
        let server = server.start();
        assert_eq!(Recording::open(None, &server.env()).unwrap().read().unwrap(), Heard::Muted(true));
    }

    #[test]
    fn unplugging_or_a_dead_server_is_an_error_after_the_sound_before_it() {
        for end in [Act::Kill, Act::HangUp] {
            let server = FakeServer { acts: vec![Act::Play(ramp(4800)), end], ..Default::default() }.start();
            let (got, _, error) = all(&mut Recording::open(None, &server.env()).unwrap());
            assert_eq!(got.len(), 4800);
            assert_eq!(error.unwrap().kind, ErrorKind::MicrophoneGone);
        }
    }

    #[test]
    fn errors_say_what_to_do() {
        let open = |server: FakeServer, id: Option<&str>| Recording::open(id, &server.start().env()).err().unwrap();
        let gone = open(FakeServer::default(), Some("studio"));
        assert_eq!(gone.kind, ErrorKind::MicrophoneGone);
        assert!(gone.fix.contains("USB Headset"), "{gone}");
        assert_eq!(open(FakeServer { refuse: Some(1), ..Default::default() }, None).kind, ErrorKind::PermissionDenied);
        let mut only_monitor = FakeServer::default();
        only_monitor.devices.truncate(1);
        assert_eq!(open(only_monitor, None).kind, ErrorKind::NoMicrophone);
        let nowhere = |name: &str| (name == "PULSE_SERVER").then(|| "unix:/nonexistent/native".to_string());
        assert_eq!(list(&nowhere).unwrap_err().kind, ErrorKind::NoSoundSystem);
    }

    #[test]
    fn server_addresses_follow_the_environment() {
        let env = |name: &str| match name {
            "PULSE_SERVER" => Some("{a1b2}unix:/tmp/p tcp:box:4713".to_string()),
            _ => None,
        };
        assert_eq!(addresses(&env), ["unix:/tmp/p", "tcp:box:4713"]);
        let env = |name: &str| (name == "XDG_RUNTIME_DIR").then(|| "/run/me".to_string());
        assert_eq!(addresses(&env)[0], "unix:/run/me/pulse/native");
    }

    #[test]
    fn damaged_messages_are_errors_not_panics() {
        let good = Writer::command(2, 9).spec(5, 1, 48_000).string(Some("x")).properties(&[("a", "b")]).0;
        for cut in 0..good.len() {
            let mut r = Reader(&good[..cut]);
            let _ = (|| -> io::Result<()> {
                r.u32()?;
                r.u32()?;
                r.spec()?;
                r.string()?;
                r.properties()?;
                Ok(())
            })()
            .unwrap_err();
        }
        let mut packets = Packets::default();
        packets.push(&header(0, MAX_PACKET + 1));
        assert!(packets.next().is_err());
    }
}
