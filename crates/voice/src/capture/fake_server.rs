//! A pretend PulseAudio server for tests: it speaks the protocol over a real
//! socket and "records" sound it was given. No microphone is involved.

use std::io::{Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::pulse::{command, header, Packets, Reader, Writer, CONTROL, FLOAT32, VERSION};

#[derive(Clone, Debug)]
pub enum Act {
    /// Interleaved samples at the device's rate.
    Play(Vec<f32>),
    Mute(bool),
    MoveTo(usize),
    Suspend(bool),
    /// The device is unplugged and nothing takes over.
    Kill,
    /// The server dies.
    HangUp,
}

#[derive(Clone)]
pub struct Device {
    pub name: &'static str,
    pub description: &'static str,
    pub monitor: bool,
    pub muted: bool,
}

#[derive(Clone)]
pub struct FakeServer {
    pub devices: Vec<Device>,
    pub default: Option<&'static str>,
    pub rate: u32,
    pub channels: u8,
    /// What happens once a recording starts.
    pub acts: Vec<Act>,
    /// Sound is sent this many times faster than it would be recorded.
    pub speed: f64,
    /// Refuse to record with this error number.
    pub refuse: Option<u32>,
}

impl Default for FakeServer {
    fn default() -> FakeServer {
        let device = |name, description, monitor| Device { name, description, monitor, muted: false };
        FakeServer {
            devices: vec![
                device("speaker.monitor", "Monitor of Speaker", true),
                device("built-in", "Built-in Microphone", false),
                device("headset", "USB Headset", false),
            ],
            default: Some("built-in"),
            rate: 48_000,
            channels: 1,
            acts: Vec::new(),
            speed: 1000.0,
            refuse: None,
        }
    }
}

/// The running server. `recording` tells whether a client has a microphone open.
pub struct Running {
    folder: tempfile::TempDir,
    pub recording: Arc<AtomicBool>,
}

impl Running {
    pub fn socket(&self) -> PathBuf {
        self.folder.path().join("native")
    }

    /// The environment that leads a client to this server.
    pub fn env(&self) -> impl Fn(&str) -> Option<String> + Send + Sync + Clone + 'static {
        let server = format!("unix:{}", self.socket().display());
        move |name: &str| (name == "PULSE_SERVER").then(|| server.clone())
    }
}

impl FakeServer {
    pub fn start(self) -> Running {
        let folder = tempfile::tempdir().unwrap();
        let listener = UnixListener::bind(folder.path().join("native")).unwrap();
        let recording = Arc::new(AtomicBool::new(false));
        let shared = recording.clone();
        std::thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let (server, recording) = (self.clone(), shared.clone());
                std::thread::spawn(move || {
                    let _ = server.serve(socket, &recording);
                    recording.store(false, Ordering::SeqCst);
                });
            }
        });
        Running { folder, recording }
    }

    fn source(&self, w: Writer, index: usize) -> Writer {
        let d = &self.devices[index];
        w.u32(index as u32)
            .string(Some(d.name))
            .string(Some(d.description))
            .spec(3, self.channels, self.rate)
            .channel_map(&vec![0; self.channels as usize])
            .u32(1)
            .volumes(&vec![0x10000; self.channels as usize])
            .bool(d.muted)
            .u32(if d.monitor { 0 } else { u32::MAX })
            .string(None)
            .usec(0)
            .string(Some("fake"))
            .u32(0)
            .properties(&[("device.class", "sound")])
            .usec(0)
            .volume(0x10000)
            .u32(0)
            .u32(0x10001)
            .u32(u32::MAX)
            .u32(1)
            .string(Some("port"))
            .string(Some("Port"))
            .u32(100)
            .string(Some("port"))
    }

    fn serve(mut self, mut socket: UnixStream, recording: &AtomicBool) -> std::io::Result<()> {
        socket.set_read_timeout(Some(Duration::from_millis(1)))?;
        let mut packets = Packets::default();
        // Set once a recording runs: what is left to do, and when.
        let mut acts: Option<std::collections::VecDeque<Act>> = None;
        let mut due = Instant::now();
        let mut source = 0;
        loop {
            let mut buffer = [0; 4096];
            match socket.read(&mut buffer) {
                Ok(0) => return Ok(()),
                Ok(n) => packets.push(&buffer[..n]),
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) => return Err(err),
            }
            while let Some((_, payload)) = packets.next()? {
                let mut r = Reader(&payload);
                let (kind, request) = (r.u32()?, r.u32()?);
                let mut reply = Writer::command(command::REPLY, request);
                match kind {
                    command::AUTH => {
                        assert_eq!(r.u32()?, VERSION);
                        assert_eq!(r.bytes()?.len(), 256);
                        reply = reply.u32(35);
                    }
                    command::SET_CLIENT_NAME => {
                        assert!(r.properties()?.contains(&("application.name".into(), "Meccha".into())));
                        reply = reply.u32(7);
                    }
                    command::GET_SERVER_INFO => {
                        reply = reply.string(Some("fake")).string(Some("1")).string(Some("me")).string(Some("here"));
                        reply = reply.spec(3, 2, 48_000).string(None).string(self.default).u32(1).channel_map(&[1, 2]);
                    }
                    command::GET_SOURCE_INFO_LIST => {
                        reply = (0..self.devices.len()).fold(reply, |w, i| self.source(w, i));
                    }
                    command::GET_SOURCE_INFO => reply = self.source(reply, r.u32()? as usize),
                    command::CREATE_RECORD_STREAM => {
                        r.spec()?;
                        r.channel_map()?;
                        r.u32()?;
                        let wanted = r.string()?;
                        if let Some(code) = self.refuse {
                            reply = Writer::command(command::ERROR, request).u32(code);
                        } else {
                            source = self.devices.iter().position(|d| Some(d.name) == wanted.as_deref()).unwrap();
                            reply = reply.u32(3).u32(9).u32(1 << 22).u32(3840).spec(FLOAT32, self.channels, self.rate);
                            reply = reply.channel_map(&vec![0; self.channels as usize]).u32(source as u32);
                            reply = reply.string(wanted.as_deref()).bool(false).usec(20_000);
                            acts = Some(std::mem::take(&mut self.acts).into());
                            due = Instant::now();
                            recording.store(true, Ordering::SeqCst);
                        }
                    }
                    _ => {}
                }
                send(&mut socket, CONTROL, &reply.0)?;
            }
            let Some(acts) = &mut acts else { continue };
            if Instant::now() < due {
                continue;
            }
            let event = |kind| Writer::command(kind, u32::MAX);
            match acts.pop_front() {
                None => {}
                Some(Act::Play(mut sound)) => {
                    let packet = self.rate as usize / 50 * self.channels as usize;
                    let rest = sound.split_off(packet.min(sound.len()));
                    let bytes: Vec<u8> = sound.iter().flat_map(|s| s.to_le_bytes()).collect();
                    send(&mut socket, 3, &bytes)?;
                    due += Duration::from_secs_f64(0.02 / self.speed);
                    if !rest.is_empty() {
                        acts.push_front(Act::Play(rest));
                    }
                }
                Some(Act::Mute(muted)) => {
                    self.devices[source].muted = muted;
                    send(&mut socket, CONTROL, &event(command::SUBSCRIBE_EVENT).u32(0x11).u32(source as u32).0)?;
                }
                Some(Act::MoveTo(to)) => {
                    source = to;
                    let w = event(command::RECORD_STREAM_MOVED).u32(3).u32(to as u32).string(Some(self.devices[to].name)).bool(false);
                    send(&mut socket, CONTROL, &w.u32(1 << 22).u32(3840).usec(20_000).0)?;
                }
                Some(Act::Suspend(on)) => send(&mut socket, CONTROL, &event(command::RECORD_STREAM_SUSPENDED).u32(3).bool(on).0)?,
                Some(Act::Kill) => send(&mut socket, CONTROL, &event(command::RECORD_STREAM_KILLED).u32(3).0)?,
                Some(Act::HangUp) => return Ok(()),
            }
        }
    }
}

fn send(socket: &mut UnixStream, channel: u32, payload: &[u8]) -> std::io::Result<()> {
    socket.write_all(&header(channel, payload.len()))?;
    socket.write_all(payload)
}

/// A stand-in microphone for trying the whole program by hand: serves the
/// clip in `MECCHA_TEST_CLIP` (48 kHz mono `f32`) at the speed of speech,
/// then silence, and writes its address to `MECCHA_TEST_CLIP_ADDRESS`.
#[test]
#[ignore = "runs until stopped; docs/TESTING.md"]
fn serve_a_clip() {
    let bytes = std::fs::read(std::env::var("MECCHA_TEST_CLIP").unwrap()).unwrap();
    let mut sound = vec![0.0; 24_000];
    sound.extend(bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
    sound.extend(std::iter::repeat_n(0.0, 48_000 * 60));
    let server = FakeServer { acts: vec![Act::Play(sound)], speed: 1.0, ..FakeServer::default() }.start();
    std::fs::write(std::env::var("MECCHA_TEST_CLIP_ADDRESS").unwrap(), format!("unix:{}", server.socket().display())).unwrap();
    std::thread::sleep(Duration::from_secs(600));
}
