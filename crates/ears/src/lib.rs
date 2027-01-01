//! Ears for what the computer plays: a video, a game, a voice message, a
//! song, an alert.
//!
//! ```text
//! what is played ─► one clock ─► measures (crates/watch) ─► facts
//!   win, pulse,       mix.rs  └► speech (crates/voice) ───► timed lines
//!   mac, remote                  listening.rs
//! ```
//!
//! **Never a microphone.** This crate can only open what is played:
//! - Linux ([`pulse`]): a record stream needs a `Monitor`, which is made only
//!   from a source the sound server itself calls the monitor of a loudspeaker.
//! - Windows ([`win`]): a `Speaker`, made only from a device whose direction
//!   is "render", opened only as a loopback; or one program's own output.
//! - macOS ([`mac`]): a tap on what processes play, in a device of its own
//!   that has no other part, so no input either.
//!
//! No other way in exists here, and `tests::no_way_to_a_microphone` reads the
//! sources to keep it so.

pub mod keep;
pub mod listening;
#[cfg(target_os = "macos")]
pub mod mac;
pub mod mix;
#[cfg(target_os = "linux")]
pub mod pulse;
pub mod remote;
pub mod say;
pub mod steps;
pub mod who;
#[cfg(windows)]
pub mod win;

pub use listening::{letters, Brief, Heard, Line, Listening, Options, Said, Step, Written};
pub use meccha_watch::moments::{Moment, Side, What};

use serde::{Deserialize, Serialize};

pub type Result<T> = std::result::Result<T, String>;

/// Everything is brought to this rate, with two channels.
pub const RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;

/// What to hear.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    /// All that comes out of the loudspeakers.
    Everything,
    /// One program of the person's desktop with the processes it started, by
    /// its name, and by one of its processes where that is known.
    Program { name: String, pid: Option<u32> },
    /// A process of the system Meccha itself runs in. The same as `Program`
    /// but in WSL, where the desktop is that of Windows.
    Own { name: String, pid: u32 },
}

impl Target {
    pub fn name(&self) -> &str {
        match self {
            Target::Everything => "everything this computer plays",
            Target::Program { name, .. } | Target::Own { name, .. } => name,
        }
    }

    fn pid(&self) -> Option<u32> {
        match self {
            Target::Everything => None,
            Target::Program { pid, .. } => *pid,
            Target::Own { pid, .. } => Some(*pid),
        }
    }
}

/// A program that has sound open.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Running {
    pub name: String,
    pub pid: u32,
    /// It plays now, and has not only opened its sound.
    pub playing: bool,
}

/// Something being played, as one steady stream of interleaved samples at
/// [`RATE`] with [`CHANNELS`]: where nothing plays there is silence, so that
/// the samples are also the clock.
pub trait Played {
    /// Waits a moment and gives what came since. An error is the end.
    fn read(&mut self) -> Result<Vec<f32>>;

    /// Whether the program has its sound open. `None`: not known.
    fn open(&self) -> Option<bool> {
        None
    }

    /// Silence that may be none, because the system gives reason to think so.
    /// Asked for after each read; what is over comes once.
    fn doubt(&mut self) -> Option<Doubt> {
        None
    }
}

/// From when to when nothing came although something may have been played,
/// both as time before now; `to` is zero while it goes on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Doubt {
    pub from: std::time::Duration,
    pub to: std::time::Duration,
    pub why: &'static str,
}

/// Meccha runs in WSL, where the person's desktop and its sound are those of
/// Windows.
pub fn in_wsl() -> bool {
    cfg!(target_os = "linux") && std::fs::read_to_string("/proc/sys/kernel/osrelease").is_ok_and(|r| r.to_ascii_lowercase().contains("microsoft"))
}

/// Begin to hear. Call it on the thread that reads: what the systems hand
/// out belongs to it.
pub fn open(target: &Target) -> Result<Box<dyn Played>> {
    if in_wsl() && !matches!(target, Target::Own { .. }) {
        return Ok(Box::new(remote::Remote::open(target)?));
    }
    steps::step("open the sound", || here(target))
}

/// What the computer plays, all of it, for a film (`meccha_watch::record`).
pub fn for_a_film() -> meccha_watch::record::heard::OpensSound {
    use meccha_watch::record::heard::{Hears, HEARD};
    const _: () = assert!(HEARD == RATE && CHANNELS == 2);
    struct All(Box<dyn Played>);
    impl Hears for All {
        fn next(&mut self) -> Result<Vec<f32>> {
            self.0.read()
        }
        fn doubt(&mut self) -> Option<String> {
            self.0.doubt().map(|doubt| doubt.why.to_string())
        }
    }
    Box::new(|| Ok(Box::new(All(open(&Target::Everything)?)) as Box<dyn Hears>))
}

/// By the system this runs on.
pub(crate) fn here(target: &Target) -> Result<Box<dyn Played>> {
    #[cfg(target_os = "linux")]
    return Ok(Box::new(pulse::Pulse::open(target, &meccha_voice::env::var)?));
    #[cfg(windows)]
    return Ok(Box::new(win::Windows::open(target)?));
    #[cfg(target_os = "macos")]
    return Ok(Box::new(mac::Mac::open(target)?));
    #[allow(unreachable_code)]
    {
        let _ = target;
        Err("Meccha cannot hear what this system plays yet: only Linux, Windows and macOS.".into())
    }
}

/// The programs that have sound open now, those that play first.
pub fn running() -> Result<Vec<Running>> {
    let mut all = if in_wsl() { remote::running()? } else { soon(running_here)? };
    all.sort_by(|a, b| b.playing.cmp(&a.playing).then_with(|| a.name.cmp(&b.name)));
    all.dedup_by(|a, b| a.name == b.name);
    Ok(all)
}

/// What a system says within two seconds: a sound system that hangs holds
/// nobody up. While one question is without an answer no other is asked.
fn soon<T: Send + 'static>(asks: fn() -> Result<T>) -> Result<T> {
    use std::sync::atomic::{AtomicBool, Ordering};
    static HANGS: AtomicBool = AtomicBool::new(false);
    const NOT: &str = "The sound system of this computer does not answer";
    if HANGS.load(Ordering::Relaxed) {
        return Err(NOT.into());
    }
    let (says, said) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = says.send(asks());
        HANGS.store(false, Ordering::Relaxed);
    });
    said.recv_timeout(std::time::Duration::from_secs(2)).unwrap_or_else(|why| {
        if why == std::sync::mpsc::RecvTimeoutError::Timeout {
            HANGS.store(true, Ordering::Relaxed);
            // It may have answered in this very moment.
            if !matches!(said.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
                HANGS.store(false, Ordering::Relaxed);
            }
        }
        Err(NOT.into())
    })
}

pub(crate) fn running_here() -> Result<Vec<Running>> {
    #[cfg(target_os = "linux")]
    return pulse::running(&meccha_voice::env::var);
    #[cfg(windows)]
    return win::running();
    #[cfg(target_os = "macos")]
    return mac::running();
    #[allow(unreachable_code)]
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    /// Whoever asks who plays is answered, also where the system is not.
    #[test]
    fn a_sound_system_that_hangs_holds_nobody() {
        fn hangs() -> super::Result<()> {
            std::thread::sleep(std::time::Duration::from_secs(4));
            Ok(())
        }
        let began = std::time::Instant::now();
        assert!(super::soon(hangs).is_err());
        assert!(began.elapsed() < std::time::Duration::from_millis(3_500), "{:?}", began.elapsed());
        let again = std::time::Instant::now();
        assert!(super::soon(hangs).is_err() && again.elapsed() < std::time::Duration::from_millis(500), "one question at a time");
        std::thread::sleep(std::time::Duration::from_secs(3));
        assert_eq!(super::soon(|| Ok(())), Ok(()), "it answers again");
    }

    /// The words with which the systems open microphones. None of them may
    /// stand in this crate's code; what does open sound stands in one place
    /// each, behind a type that is made only from something that plays.
    #[test]
    fn no_way_to_a_microphone() {
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut code = String::new();
        for file in std::fs::read_dir(folder).unwrap() {
            let path = file.unwrap().path();
            let text = std::fs::read_to_string(&path).unwrap();
            // This very list is not code that opens anything.
            let text = if path.ends_with("lib.rs") { text.split("mod tests {").next().unwrap().to_string() } else { text };
            code.extend(text.lines().filter(|l| !l.trim_start().starts_with("//")).map(|l| format!("{l}\n")));
        }
        for word in ["eCapture", "eAll", "waveIn", "AudioQueueNewInput", "\"inpt\"", "b\"dIn \"", "kAudioDevicePropertyScopeInput", "capture::open", "Recording::", "default_source", "snd_pcm", "parec", "arecord", "AVCapture"] {
            assert!(!code.contains(word), "{word} opens or names a microphone");
        }
        let once = |word: &str| assert_eq!(code.matches(word).count(), 1, "{word} stands in more than the one place that is checked");
        once("command::CREATE_RECORD_STREAM");
        once("AudioHardwareCreateProcessTap\"");
        once("GetDefaultAudioEndpoint(");
        once(".Activate::<IAudioClient>(");
        once("(\"subdevices\", Cf::array(&[]))");
    }
}
