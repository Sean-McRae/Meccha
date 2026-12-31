//! Where a voice comes from. One interface for all of them: a sentence goes
//! in, sound comes out piece by piece, and Meccha plays it itself. So it can
//! fall silent at once, knows how far it was heard, and knows its own sound.
//!
//! [`System`] is the voice this computer already has. It needs nothing to be
//! fetched, and stands in for the languages no other voice speaks.
//! [`chosen`] is the one place that decides who speaks, wherever Meccha does.

use std::cell::Cell;
use std::io::Write as _;
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver};

use super::super::settings::{Settings, SPEEDS, SYSTEM};
use super::super::{spawn, ErrorKind, VoiceError};
use super::natural::{self, Speaker};
use super::tempo::Tempo;

/// Takes the rate and samples of the next piece; false ends the sentence.
pub type Emit<'a> = &'a mut dyn FnMut(u32, &[f32]) -> bool;

pub trait Mouth: Send {
    /// Says one sentence in `language` ("en").
    fn say(&mut self, text: &str, language: &str, emit: Emit) -> Result<(), VoiceError>;

    /// Does ahead what the first sentence would wait for.
    fn warm_up(&mut self) {}

    /// Who said the last sentence, in words for the person.
    fn who(&self) -> String {
        OWN.to_string()
    }
}

const OWN: &str = "this computer's own voice";

/// Who speaks, as the person chose it: a voice like a person's for the
/// language it knows, this computer's own for all others and while the other
/// has not been fetched. Never fetches anything.
pub fn chosen() -> Box<dyn Mouth> {
    Box::new(Chosen::default())
}

/// The same voice at the speed it has by itself: for what others will hear,
/// a film. How fast the person likes to listen is their own matter.
pub fn unhurried() -> Box<dyn Mouth> {
    Box::new(Chosen { speed: Some(1.0), ..Chosen::default() })
}

/// The voice the person chose; none is this computer's own.
pub fn speaker(settings: &Settings) -> Option<&'static Speaker> {
    let name = settings.speaks_as.as_deref().unwrap_or(natural::DEFAULT);
    if name.eq_ignore_ascii_case(SYSTEM) { None } else { natural::speaker(name).or_else(|| natural::speaker(natural::DEFAULT)) }
}

/// Whether a sentence in `language` is said by the voice they chose, and if
/// not, why.
fn can(speaker: &Speaker, language: &str) -> Result<(), String> {
    if language != natural::LANGUAGE {
        Err(format!("{} speaks only English", speaker.name))
    } else if !natural::installed() {
        Err(format!("{} is not downloaded", speaker.name))
    } else if natural::too_slow() {
        Err(format!("this computer is too slow for {}", speaker.name))
    } else {
        Ok(())
    }
}

/// Whether [`chosen`] says it with a voice of Meccha's.
pub fn is_natural(settings: &Settings, language: &str) -> bool {
    speaker(settings).is_some_and(|speaker| can(speaker, language).is_ok())
}

/// What [`chosen`] gives.
#[derive(Default)]
pub struct Chosen {
    /// Instead of what the person set: to let them hear a voice first.
    pub voice: Option<String>,
    pub speed: Option<f32>,
    system: Later,
    who: String,
}

/// This computer's own voice, started beside whatever else begins: that takes
/// seconds on some computers, and it is seldom the one that speaks first.
#[derive(Default)]
struct Later {
    system: System,
    coming: Option<Receiver<System>>,
}

impl Mouth for Later {
    fn say(&mut self, text: &str, language: &str, emit: Emit) -> Result<(), VoiceError> {
        if let Some(Ok(system)) = self.coming.take().map(|c| c.recv()) {
            self.system = system;
        }
        self.system.say(text, language, emit)
    }

    fn warm_up(&mut self) {
        let (ready, coming) = channel();
        spawn("voice-system", move || {
            let mut system = System::new();
            system.warm_up();
            let _ = ready.send(system);
        });
        self.coming = Some(coming);
    }
}

impl Chosen {
    /// This voice at this speed, whatever is set.
    pub fn of(voice: &str, speed: f32) -> Chosen {
        Chosen { voice: Some(voice.into()), speed: Some(speed), ..Chosen::default() }
    }

    /// Read each time: another choice counts from the next sentence on.
    fn settings(&self) -> Settings {
        let mut settings = Settings::load().unwrap_or_default();
        settings.speaks_as = self.voice.clone().or(settings.speaks_as);
        settings.speed = self.speed.or(settings.speed);
        settings
    }
}

impl Mouth for Chosen {
    fn say(&mut self, text: &str, language: &str, emit: Emit) -> Result<(), VoiceError> {
        say_as(&self.settings(), &mut self.system, &mut self.who, text, language, emit)
    }

    fn warm_up(&mut self) {
        let settings = self.settings();
        let theirs = settings.language.as_deref();
        let natural = speaker(&settings).filter(|_| theirs.is_none_or(|l| l == natural::LANGUAGE) && natural::installed());
        if let Some(speaker) = natural {
            natural::warm_up(speaker);
        }
        if natural.is_none() || theirs.is_none() {
            self.system.warm_up();
        }
    }

    fn who(&self) -> String {
        self.who.clone()
    }
}

fn say_as(settings: &Settings, system: &mut dyn Mouth, who: &mut String, text: &str, language: &str, emit: Emit) -> Result<(), VoiceError> {
    let speed = settings.speed.unwrap_or(1.0).clamp(*SPEEDS.start(), *SPEEDS.end());
    let (mut tempo, heard, mut goes_on) = (None::<(u32, Tempo)>, Cell::new(false), true);
    let mut pass = |rate: u32, sound: &[f32]| {
        heard.set(true);
        goes_on = if speed == 1.0 {
            emit(rate, sound)
        } else {
            let sound = tempo.get_or_insert_with(|| (rate, Tempo::new(rate, speed))).1.push(sound);
            sound.is_empty() || emit(rate, &sound)
        };
        goes_on
    };
    let wanted = speaker(settings).map(|speaker| (speaker, can(speaker, language)));
    let mut said = match &wanted {
        Some((speaker, Ok(()))) => natural::say(speaker, text, &mut pass),
        _ => system.say(text, language, &mut pass),
    };
    *who = match &wanted {
        None => OWN.to_string(),
        Some((speaker, Ok(()))) => speaker.name.to_string(),
        Some((_, Err(why))) => format!("{OWN} ({why})"),
    };
    // What cannot speak is stood in for, unless half a sentence was heard.
    if let (Some((speaker, Ok(()))), Err(error), false) = (&wanted, &said, heard.get()) {
        if system.say(text, language, &mut pass).is_ok() {
            *who = format!("{OWN} ({} did not speak: {})", speaker.name, error.message);
            said = Ok(());
        }
    }
    if let (Some((speaker, Err(_))), Err(error), natural::LANGUAGE) = (&wanted, &mut said, language) {
        error.fix = format!("{}, or download {} in the settings under Voice", error.fix.trim_end_matches(", then try again"), speaker.name);
    }
    if let (true, Some((rate, tempo))) = (goes_on, tempo) {
        let rest = tempo.finish();
        if !rest.is_empty() {
            emit(rate, &rest);
        }
    }
    said
}

fn none(why: impl std::fmt::Display) -> VoiceError {
    VoiceError::new(ErrorKind::NoSoundSystem, format!("This computer's own voice did not speak ({why})"), fix())
}

fn fix() -> &'static str {
    if cfg!(target_os = "linux") {
        "Install one, for example the package espeak-ng, then try again"
    } else {
        "Check that a voice is installed in the system's settings for speech"
    }
}

/// The samples of a WAV file, mono, and their rate.
pub fn wave(bytes: &[u8]) -> Option<(u32, Vec<f32>)> {
    let number = |at: usize, len: usize| bytes.get(at..at + len).map(|b| b.iter().rev().fold(0u32, |n, b| n << 8 | u32::from(*b)));
    if bytes.get(..4)? != b"RIFF" || bytes.get(8..12)? != b"WAVE" {
        return None;
    }
    let (mut at, mut format) = (12, None);
    loop {
        let (name, len) = (bytes.get(at..at + 4)?, number(at + 4, 4)? as usize);
        let body = at + 8;
        match name {
            b"fmt " => format = Some((number(body, 2)?, number(body + 2, 2)?.max(1) as usize, number(body + 4, 4)?, number(body + 14, 2)?)),
            b"data" => {
                let (kind, channels, rate, bits) = format?;
                // Written to a pipe, the length is not known and says too much.
                let data = &bytes[body..body.saturating_add(len).min(bytes.len())];
                let samples: Vec<f32> = match (kind, bits) {
                    (3, 32) => data.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect(),
                    (_, 16) => data.chunks_exact(2).map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0).collect(),
                    _ => return None,
                };
                return Some((rate, samples.into_iter().step_by(channels).collect()));
            }
            _ => {}
        }
        at = body.checked_add(len)?.checked_add(len % 2)?;
    }
}

/// The other way round: a WAV file of 16 bits.
pub fn as_wave(rate: u32, sound: &[f32]) -> Vec<u8> {
    let len = sound.len() as u32 * 2;
    let mut out = b"RIFF".to_vec();
    out.extend((36 + len).to_le_bytes());
    out.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    out.extend(rate.to_le_bytes());
    out.extend((rate * 2).to_le_bytes());
    out.extend(b"\x02\0\x10\0data");
    out.extend(len.to_le_bytes());
    out.extend(sound.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes()));
    out
}

/// Runs a program of the system that reads the sentence from its standard
/// input, never as an argument, and returns what it wrote.
#[cfg(not(windows))]
fn run(command: &mut Command, text: &str) -> std::io::Result<Vec<u8>> {
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    if let Some(mut input) = child.stdin.take() {
        input.write_all(text.as_bytes())?;
    }
    Ok(child.wait_with_output()?.stdout)
}

/// This computer's own voice.
#[derive(Default)]
pub struct System {
    #[cfg(windows)]
    helper: Option<windows::Helper>,
    /// The voices there are: name and language.
    #[cfg(target_os = "macos")]
    voices: Option<Vec<(String, String)>>,
}

impl System {
    pub fn new() -> System {
        System::default()
    }
}

#[cfg(target_os = "linux")]
impl Mouth for System {
    fn say(&mut self, text: &str, language: &str, emit: Emit) -> Result<(), VoiceError> {
        let mut last = none("no program for it is installed");
        for program in ["espeak-ng", "espeak"] {
            match run(Command::new(program).args(["--stdin", "--stdout", "-v", language]), text) {
                Ok(bytes) => match wave(&bytes) {
                    Some((rate, sound)) => {
                        emit(rate, &sound);
                        return Ok(());
                    }
                    None => last = none(format_args!("{program} gave no sound")),
                },
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => last = none(error),
            }
        }
        Err(last)
    }
}

#[cfg(target_os = "macos")]
impl System {
    /// The voice for a language: the person's own where it speaks it, else
    /// the first the system names.
    fn voice(&mut self, language: &str) -> Option<String> {
        let voices = self.voices.get_or_insert_with(|| {
            let list = Command::new("say").args(["-v", "?"]).stdin(Stdio::null()).stderr(Stdio::null()).output();
            named(&String::from_utf8_lossy(&list.map(|l| l.stdout).unwrap_or_default()))
        });
        voices.iter().find(|(_, of)| of == language).map(|(name, _)| name.clone())
    }
}

/// `Anna                de_DE    # Hallo, ich heiße Anna.`
#[cfg(any(target_os = "macos", test))]
fn named(list: &str) -> Vec<(String, String)> {
    let one = |line: &str| {
        let (name, locale) = line.split_once(" #")?.0.trim_end().rsplit_once(char::is_whitespace)?;
        let language = locale.split(['_', '-']).next()?.to_lowercase();
        Some((name.trim().to_string(), language))
    };
    list.lines().filter_map(one).collect()
}

#[cfg(target_os = "macos")]
impl Mouth for System {
    fn say(&mut self, text: &str, language: &str, emit: Emit) -> Result<(), VoiceError> {
        // `say` writes sound only to a file with a name.
        let file = std::env::temp_dir().join(format!("meccha-voice-{}.wav", uuid::Uuid::new_v4()));
        let mut command = Command::new("say");
        if let Some(voice) = self.voice(language) {
            command.args(["-v", &voice]);
        }
        command.args(["--file-format=WAVE", "--data-format=LEI16@22050", "-f", "-", "-o"]).arg(&file);
        let ran = run(&mut command, text);
        let bytes = std::fs::read(&file);
        let _ = std::fs::remove_file(&file);
        let (rate, sound) = ran.and(bytes).map_err(none).and_then(|b| wave(&b).ok_or_else(|| none("it gave no sound")))?;
        emit(rate, &sound);
        Ok(())
    }

    fn warm_up(&mut self) {
        self.voice("en");
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::io::{BufRead as _, BufReader};
    use std::os::windows::process::CommandExt as _;
    use std::process::{Child, ChildStdin, ChildStdout};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// Reads a language and a sentence, both in Base64, and answers with a
    /// WAV file in Base64, or with `!` and what went wrong.
    const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Speech
$s = New-Object System.Speech.Synthesis.SpeechSynthesizer
$own = $s.Voice
$utf = [Text.Encoding]::UTF8
[Console]::Out.WriteLine('ready')
while ($null -ne ($line = [Console]::In.ReadLine())) {
  try {
    $parts = $line.Split(' ')
    $language = $utf.GetString([Convert]::FromBase64String($parts[0]))
    $text = $utf.GetString([Convert]::FromBase64String($parts[1]))
    $voice = $own
    if ($own.Culture.TwoLetterISOLanguageName -ne $language) {
      $fit = $s.GetInstalledVoices() | Where-Object { $_.Enabled -and $_.VoiceInfo.Culture.TwoLetterISOLanguageName -eq $language } | Select-Object -First 1
      if ($fit) { $voice = $fit.VoiceInfo }
    }
    $s.SelectVoice($voice.Name)
    $sound = New-Object IO.MemoryStream
    $s.SetOutputToWaveStream($sound)
    $s.Speak($text)
    $s.SetOutputToNull()
    [Console]::Out.WriteLine([Convert]::ToBase64String($sound.ToArray()))
  } catch { [Console]::Out.WriteLine('!' + $_.Exception.Message.Replace("`r", ' ').Replace("`n", ' ')) }
}
"#;

    /// The system's own shell, which can reach its voices, kept while the
    /// mode is on: starting it takes most of a second.
    pub struct Helper {
        child: Child,
        input: ChildStdin,
        output: BufReader<ChildStdout>,
    }

    impl Drop for Helper {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    impl Helper {
        fn start() -> std::io::Result<Helper> {
            let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
            let shell = std::path::Path::new(&root).join("System32\\WindowsPowerShell\\v1.0\\powershell.exe");
            let script: Vec<u8> = SCRIPT.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let mut child = Command::new(shell)
                .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-EncodedCommand", &encode(&script)])
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
                return Err(std::io::ErrorKind::BrokenPipe.into());
            };
            let mut helper = Helper { child, input, output: BufReader::new(output) };
            while helper.line()? != "ready" {}
            Ok(helper)
        }

        fn line(&mut self) -> std::io::Result<String> {
            let mut line = String::new();
            if self.output.read_line(&mut line)? == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            Ok(line.trim().to_string())
        }

        fn say(&mut self, text: &str, language: &str) -> std::io::Result<String> {
            writeln!(self.input, "{} {}", encode(language.as_bytes()), encode(text.as_bytes()))?;
            self.input.flush()?;
            self.line()
        }
    }

    impl Mouth for System {
        fn say(&mut self, text: &str, language: &str, emit: Emit) -> Result<(), VoiceError> {
            if self.helper.is_none() {
                self.helper = Some(Helper::start().map_err(none)?);
            }
            let Some(helper) = self.helper.as_mut() else { return Err(none("it did not start")) };
            let said = match helper.say(text, language) {
                Ok(said) => said,
                Err(error) => {
                    self.helper = None;
                    return Err(none(error));
                }
            };
            if let Some(why) = said.strip_prefix('!') {
                return Err(none(why));
            }
            let (rate, sound) = decode(&said).and_then(|bytes| wave(&bytes)).ok_or_else(|| none("it gave no sound"))?;
            emit(rate, &sound);
            Ok(())
        }

        fn warm_up(&mut self) {
            if self.helper.is_none() {
                self.helper = Helper::start().ok();
            }
        }
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
impl Mouth for System {
    fn say(&mut self, _: &str, _: &str, _: Emit) -> Result<(), VoiceError> {
        Err(none("Meccha knows none on this system"))
    }
}

#[cfg(any(windows, test))]
const SIGNS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

#[cfg(any(windows, test))]
fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for part in bytes.chunks(3) {
        let n = part.iter().fold(0u32, |n, b| n << 8 | u32::from(*b)) << (8 * (3 - part.len()));
        for at in 0..4 {
            out.push(if at <= part.len() { SIGNS[(n >> (18 - 6 * at) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

#[cfg(any(windows, test))]
fn decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut held, mut bits) = (0u32, 0);
    for sign in text.trim_end_matches('=').bytes() {
        held = held << 6 | SIGNS.iter().position(|s| *s == sign)? as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((held >> bits) as u8);
            held &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// A voice nobody hears, as long as a person would take: for tests and for
/// trying the interface by hand.
pub struct Silent;

impl Mouth for Silent {
    fn say(&mut self, text: &str, _: &str, emit: Emit) -> Result<(), VoiceError> {
        // 15 letters a second, in pieces of a tenth of a second.
        for _ in 0..(text.chars().count() * 10).div_ceil(15) {
            if !emit(16_000, &[0.0; 1600]) {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sixty_four_signs_there_and_back() {
        for text in ["", "a", "ab", "abc", "Grüße, 世界"] {
            assert_eq!(decode(&encode(text.as_bytes())).as_deref(), Some(text.as_bytes()));
        }
        assert_eq!(encode(b"ab"), "YWI=");
    }

    /// Says it in two pieces, or cannot.
    struct Plain(bool);

    impl Mouth for Plain {
        fn say(&mut self, _: &str, _: &str, emit: Emit) -> Result<(), VoiceError> {
            if !self.0 {
                return Err(VoiceError::new(ErrorKind::NoSoundSystem, "none", "Install one, then try again"));
            }
            let _ = emit(16_000, &[0.1; 8000]) && emit(16_000, &[0.1; 8000]);
            Ok(())
        }
    }

    fn as_chosen(settings: Settings, works: bool, language: &str) -> (Result<(), VoiceError>, String, usize) {
        let (mut who, mut samples) = (String::new(), 0);
        let said = say_as(&settings, &mut Plain(works), &mut who, "Hello.", language, &mut |_, sound| {
            samples += sound.len();
            true
        });
        (said, who, samples)
    }

    #[test]
    fn one_place_decides_who_speaks_and_says_why_it_is_another() {
        let system = Settings { speaks_as: Some("System".into()), ..Settings::default() };
        assert_eq!(as_chosen(system.clone(), true, "en"), (Ok(()), "this computer's own voice".into(), 16_000));
        assert!(!is_natural(&system, "en"));
        // Nobody was chosen: Everly, who speaks no German.
        let (said, who, _) = as_chosen(Settings::default(), true, "de");
        assert_eq!((said, who.as_str()), (Ok(()), "this computer's own voice (Everly speaks only English)"));
        let zoey = Settings { speaks_as: Some("zoey".into()), ..Settings::default() };
        assert_eq!(speaker(&zoey).map(|s| s.name), Some("Zoey"));
        let gone = Settings { speaks_as: Some("Nobody".into()), ..Settings::default() };
        assert_eq!(speaker(&gone).map(|s| s.name), Some("Everly"));
        if !natural::installed() {
            let (said, who, _) = as_chosen(zoey.clone(), true, "en");
            assert_eq!((said, who.as_str()), (Ok(()), "this computer's own voice (Zoey is not downloaded)"));
            assert_eq!(as_chosen(zoey, false, "en").0.unwrap_err().fix, "Install one, or download Zoey in the settings under Voice");
        }
    }

    #[test]
    fn every_voice_speaks_as_fast_as_the_person_wants() {
        let fast = Settings { speaks_as: Some(SYSTEM.into()), speed: Some(2.0), ..Settings::default() };
        let (said, _, samples) = as_chosen(fast, true, "en");
        assert!(said.is_ok() && (7_000..9_500).contains(&samples), "{samples}");
    }

    #[test]
    fn a_wave_file_is_read_also_from_a_pipe() {
        let mut file = b"RIFF\xff\xff\xff\xffWAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00".to_vec();
        file.extend(22_050u32.to_le_bytes());
        file.extend(44_100u32.to_le_bytes());
        file.extend([2, 0, 16, 0]);
        // A piece nobody needs, of an odd length.
        file.extend(b"LIST\x03\x00\x00\x00abc\x00data\xff\xff\xff\x7f");
        file.extend([0, 0, 0, 0x40, 0, 0xc0]);
        assert_eq!(wave(&file), Some((22_050, vec![0.0, 0.5, -0.5])));
        assert_eq!(wave(b"RIFF"), None);
        let (rate, sound) = wave(&as_wave(24_000, &[0.0, 0.5, -1.0])).unwrap();
        assert!(rate == 24_000 && sound.iter().zip([0.0, 0.5, -1.0]).all(|(a, b)| (a - b).abs() < 1e-3), "{sound:?}");
    }

    #[test]
    fn the_systems_list_names_voice_and_language() {
        let list = "Anna                de_DE    # Hallo!\nBad News            en_US    # Hello #1\nEddy (Englisch (US)) en_US   # Hi\n";
        let names: Vec<_> = named(list).into_iter().map(|(n, l)| format!("{n}/{l}")).collect();
        assert_eq!(names, ["Anna/de", "Bad News/en", "Eddy (Englisch (US))/en"]);
    }
}
