//! A voice like a person's, on this computer: Phonon with its thirty English
//! voices. It is fetched once, after the person agreed, and then needs no
//! internet. It speaks English; [`super::mouth::Chosen`] knows who speaks the
//! other languages.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, Once};
use std::time::{Duration, Instant};

use ptts::checkpoint::{Checkpoint, ResolveOptions};
use ptts::preprocess::Lang;
use ptts::synth::{DeviceKind, Quant, Session, SpeechOptions, Synth};

use super::super::download::{ModelFile, Package};
use super::super::{env, spawn, Download, ErrorKind, ModelOffer, VoiceError};
use super::mouth::Emit;
use super::pieces::Pieces;

/// Who speaks where nobody was chosen.
pub const DEFAULT: &str = "Everly";
/// The language of all of them.
pub const LANGUAGE: &str = "en";

const MODEL: &str = "model.q8.gguf";
const PIECES: &str = "tokenizer.json";

/// One of the voices.
pub struct Speaker {
    pub name: &'static str,
    pub woman: bool,
    pub accent: &'static str,
    file: &'static str,
}

macro_rules! phonon {
    ($file:literal) => {
        concat!("https://huggingface.co/gradium/phonon-31m-en/resolve/a924866d9e6e2ad91fc3c797d3ef28587f021026/", $file)
    };
}

macro_rules! voices {
    ($($name:literal, $woman:literal, $accent:literal, $id:literal, $sha256:literal;)*) => {
        pub const VOICES: &[Speaker] = &[$(Speaker { name: $name, woman: $woman, accent: $accent, file: concat!($id, ".safetensors") }),*];

        const PACKAGE: Package = Package {
            id: "phonon-31m-en-1",
            name: "Phonon, with 30 English voices",
            credit: "Gradium · Apache 2.0",
            files: &[
                ModelFile { name: MODEL, url: phonon!("model.q8.gguf"), bytes: 64_512_352, sha256: "a7d9aad2cd6dc66473f24a08bc6d2939030ef4d751ef82349361fbef3272dbae" },
                ModelFile { name: "config.json", url: phonon!("config.json"), bytes: 4_634, sha256: "b5d0f88353638370d94035b7d73d7d6577c0554d78f8d7ecfd40490aae39ae85" },
                ModelFile { name: PIECES, url: phonon!("tokenizer.json"), bytes: 277_967, sha256: "691a00068fa7b989f2f3e5ae5daa2d1a5bb319f2d5360deafcfb19a8bb6e7936" },
                $(ModelFile {
                    name: concat!($id, ".safetensors"),
                    url: concat!("https://huggingface.co/gradium/phonon-voices/resolve/6eb682034a8b7ddf8b0cc14664975b93f1bcb403/voices/", $id, ".safetensors"),
                    bytes: 256_136,
                    sha256: $sha256,
                }),*
            ],
        };
    };
}

voices! {
    "Everly", true, "American", "vjFyp2BcCyTlUmYb", "958ea94da14f46dd48c7f64adac11ed2ad2aa45f7ccd165dfebab5272664402e";
    "Zoey", true, "American", "NbpkqMVS3CJeq2j8", "97c7f8c253413574406ab80dd23f49c3ebb2517163b00a9bf86b9c4cf43e7e23";
    "Juniper", true, "American", "NIWIOv5vTi5eRMj8", "444378eb06b7c492b86e8fc7d13e4db1a3c0cf3e68891a960bf6f0a41a13ef35";
    "Harper", true, "American", "4SZHfMpw-p46Ywgs", "6b3da6e2d796a20c51af892c482bd6509fb88267a221aff83c870843dee2a123";
    "Hadley", true, "American", "bXwrkHhURL1VFJdG", "a879938aa9a2df0a8220bdadef88137929f71e887bd91e7db205bd5fa11661d2";
    "Delia", true, "American", "nGzMHMPAWGaJFHOo", "a0c3dcb91b2247eca56536be9ae8e8becc1c807b1136c5fe101552d6a155b24a";
    "Marlowe", true, "American", "Bla6SbVMczYnOhfK", "f739e8c4c76ee7f92e7c94a82002748c8cd22e99582ac49f7b9b94cd63786e18";
    "Brooklyn", true, "American", "D6COLz20Hw7uh3UK", "b7bf782fc1bc8b4f6200becee34d2b40f97a11bdcea0d0385e0880a3d70fda8f";
    "Easton", false, "American", "LMDIYE0Oa377Qh6Z", "45c582673cb20edb04ddcca2b5a8865ddfb0a82599efadb269021e87d20fbdd4";
    "Micah", false, "American", "40QrMVgAxFiUnP9f", "0de1098d1051686a138d068e83ff09deb5053328bc74ec9541a1fdb90bfc24da";
    "Trevor", false, "American", "0zLApsZfVLLNaEGl", "dc1341c8937af5534e6bbcc5c0fc5e7c10312229b59061228074f93683fe2261";
    "Russell", false, "American", "_6Aslh2DxfmnRLmP", "beae9e4030efce0a935fcb0f807dc0784d598bcaa87ad4aacb047436b1eaa411";
    "Preston", false, "American", "qIxlZ7Ei8KvWlyQH", "6e04b84d3ae8751b22bca0a4f63936f9cb648f4f2182b2d0788071ea1c0b68a1";
    "Miles", false, "American", "d9XCyhjo4JhkHF1d", "eab20e4f159b48cfbc01b1885804e24f681f80e7a64f909182763a4e3361bee8";
    "Sterling", false, "American", "6MFfc37kq0sBjBjy", "0447c106505097813fd0101518973934e288341b187adbfb2d0bf9b4c9a0c02e";
    "Maeve", true, "British", "6PWnV0Nq4wu7RVBT", "56494ee67d533ad227ff0dfd0b1c13ff5aa91f1ad6e596e66c2986ba3005e844";
    "Freya", true, "British", "GgfEkEJtxZR7gnpy", "eb3cd47418349e618408c16bea7153988b3ad04b41a6033039dd474a9a4dcd23";
    "Pippa", true, "British", "uem82D50GRv2Dwma", "d41a8f01d6e33450f1ce062d332914da10beee99e585dab531750706f187c48a";
    "Elodie-Rose", true, "British", "y9bQqIDnyxwqK01t", "21eade9d83b2e66b9364e1b6cd999a3a6704c000a71f27f34e05ace5cdfd58bb";
    "Imogen", true, "British", "gDT1nz7Ie36ZhL-C", "1980ab3c35fa98a25b5f3b5e643fd852e14ca8a12a4a26b06aaf1abf2a8c68b1";
    "Lottie", true, "British", "m9MxpY6IUGXtWp76", "a906ebf17e43fded12b3d6bd077abb2df33bc86eff51c1beeb82e5d416527db3";
    "Bryony", true, "British", "gfP44RlHwr2kEwk7", "bcc207a73b7885e45b49ab633d3377a10158292e3a7cef9cd6764ad107f1cb9b";
    "Tilly", true, "British", "4rdlkbxRv4m3UQTW", "1825368996affd46d115dc77a8e3b0b07dbc375e86109f8e3db44897d842c079";
    "Alfie", false, "British", "X6NceqF285Gr04gb", "4de75497fff3030168e8aa6dca23ffeb332b1bc8c25d0bf3507ceadac953ae9c";
    "Hugh", false, "British", "YyKcxPG7iIgS3jsK", "3169d74b47a54d1eb15e4c243f56393abe9fe90c7e1c308ecf96ee67618b152a";
    "Edwin", false, "British", "zUCxzrOrugTSis03", "ff1d0735b8b45710462b1d1f846da040f970c6eb62c7c2f36dbfb8e5bde74f1e";
    "Spencer", false, "British", "JOW0vchyswkQUMDS", "cc9ac1107b0ffce282374a19beb7bfa95847724e6b7afbac991b4ae4277d5e6d";
    "Toby", false, "British", "dME3IWyZBvmh1n1q", "09ab315c7f4b72b4d71e66cb756184cedfb1f14d222d096e115bf95bfe7b29dc";
    "Teddy", false, "British", "Zn7g6NxLqXlJb7Qi", "baea0ea9506f3237a5ebfc61afb7c72dbd189c5603b199ef42fbb00dbda379e0";
    "Reuben", false, "British", "CF0NgaMwHMMrHZn0", "dc537478eaadc1a5257fcda2e3501ab81e14c111a5d95a5838f350db2afd0f1a";
}

/// The one of this name, however it is written.
pub fn speaker(name: &str) -> Option<&'static Speaker> {
    VOICES.iter().find(|v| v.name.eq_ignore_ascii_case(name.trim()))
}

pub fn installed() -> bool {
    PACKAGE.installed(&env::model_folder())
}

/// What fetching them would take; ask the person before [`download`].
pub fn offer() -> ModelOffer {
    PACKAGE.offer(&env::model_folder())
}

/// Fetches them. Call it only after the person agreed to the offer.
pub fn download() -> Download {
    Download::of(|progress| PACKAGE.fetch(&env::model_folder(), progress))
}

/// The memory (some 270 MB) is given back when nothing was said for so long.
const KEEP: Duration = Duration::from_secs(5 * 60);
/// The same where the computer has little memory left for everything else.
pub const KEEP_SHORT: Duration = Duration::from_secs(60);
const LITTLE: u64 = 1_500_000_000;

struct Loaded {
    synth: Synth,
    /// The voices it has read. Reading one again makes it prepare them anew.
    known: Vec<&'static str>,
    /// Voices that are ready to speak and do not speak now.
    ready: Vec<(&'static str, Session)>,
    used: Instant,
}

/// One model for whoever speaks, also where two do at once.
static LOADED: Mutex<Option<Loaded>> = Mutex::new(None);

fn loaded() -> MutexGuard<'static, Option<Loaded>> {
    LOADED.lock().unwrap_or_else(|p| p.into_inner())
}

struct Cut(Pieces);

impl ptts::Tokenizer for Cut {
    fn encode(&self, text: &str) -> xn::Result<Vec<u32>> {
        Ok(self.0.cut(text))
    }

    fn decode(&self, ids: &[u32]) -> xn::Result<String> {
        Ok(self.0.join(ids))
    }
}

/// The library's fast way through the packed weights is chosen when a program
/// is built, and Meccha's are built for every processor. Unpacked, the way is
/// chosen by the processor it runs on.
const WEIGHTS: Quant = if cfg!(any(target_feature = "avx", target_arch = "aarch64")) { Quant::Q80 } else { Quant::F32 };

fn load(folder: &Path) -> Result<Synth, Box<dyn std::error::Error>> {
    static THREADS: Once = Once::new();
    // Its own way to say how many threads there are changes the environment
    // of every program that is started afterwards.
    THREADS.call_once(|| {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        let pool = xn::threadpool::PoolConfig { workers: (cores / 2).clamp(1, 2) - 1, spin_budget: None };
        xn::threadpool::start_pool_with(pool, |work| spawn("voice-sound", work));
    });
    let pieces = Pieces::read(&std::fs::read(folder.join(PIECES))?).ok_or("its pieces cannot be read")?;
    let checkpoint = Checkpoint::resolve(folder, ResolveOptions { quant: WEIGHTS, weights: Some(MODEL) })?;
    Ok(checkpoint.builder(Lang::En).tokenizer(Box::new(Cut(pieces))).device(DeviceKind::Cpu).build()?)
}

fn damaged(folder: &Path, error: impl std::fmt::Display) -> VoiceError {
    VoiceError::new(ErrorKind::ModelDamaged, format!("Meccha's voice cannot be used ({error})"), format!("Remove {} and download it again", folder.display()))
}

/// Found out on this computer: it would fall silent in every sentence.
static TOO_SLOW: AtomicBool = AtomicBool::new(false);
/// Times real time. Voice mode needs what is above one for the recognizer.
const ENOUGH: f64 = 1.5;

pub fn too_slow() -> bool {
    TOO_SLOW.load(Ordering::Relaxed)
}

/// Without this arithmetic (processors from before 2013, and small ones much
/// later) it can be too slow. Only there it is tried before it speaks.
fn needs_trial() -> bool {
    #[cfg(target_arch = "x86_64")]
    return !(is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma"));
    #[cfg(not(target_arch = "x86_64"))]
    false
}

/// How many times faster than it is heard a sentence is made here, the better
/// of two: the computer may be busy for a moment.
fn trial(session: &Session) -> ptts::Result<f64> {
    let mut best = 0f64;
    for _ in 0..2 {
        let (began, mut long) = (Instant::now(), 0);
        for sound in session.stream("It works as it should.")? {
            long += sound?.len();
        }
        best = best.max(long as f64 / f64::from(session.sample_rate()) / began.elapsed().as_secs_f64());
    }
    Ok(best)
}

/// This voice, ready to speak.
fn session(speaker: &'static Speaker, folder: &Path) -> Result<Session, VoiceError> {
    let mut all = loaded();
    let new = all.is_none();
    if new {
        *all = Some(Loaded { synth: load(folder).map_err(|e| damaged(folder, e))?, known: Vec::new(), ready: Vec::new(), used: Instant::now() });
        spawn("voice-unload", unload);
    }
    let Some(now) = all.as_mut() else { return Err(damaged(folder, "it is not there")) };
    now.used = Instant::now();
    if let Some(at) = now.ready.iter().position(|(name, _)| *name == speaker.name) {
        return Ok(now.ready.swap_remove(at).1);
    }
    let mut begin = || -> ptts::Result<Session> {
        if !now.known.contains(&speaker.name) {
            now.synth.add_voice_file(speaker.name, &folder.join(speaker.file))?;
            now.known.push(speaker.name);
        }
        now.synth.session_default(&SpeechOptions::default().voice(speaker.name))
    };
    let session = begin().map_err(|e| damaged(folder, e))?;
    if new && needs_trial() && trial(&session).map_err(|e| damaged(folder, e))? < ENOUGH {
        TOO_SLOW.store(true, Ordering::Relaxed);
        *all = None;
        return Err(VoiceError::new(ErrorKind::Internal, "this computer is too slow for it", "Choose this computer's own voice in the settings under Voice"));
    }
    Ok(session)
}

/// Goes when nothing was said for a while, and the model with it.
fn unload() {
    loop {
        std::thread::sleep(KEEP_SHORT / 2);
        let little = meccha_sys::machine::memory().is_some_and(|memory| memory.free < LITTLE);
        let keep = if little { KEEP_SHORT } else { KEEP };
        let mut all = loaded();
        if all.as_ref().is_none_or(|now| now.used.elapsed() >= keep) {
            *all = None;
            give_to_system();
            return;
        }
    }
}

/// The memory is given back now. What is being said is said to its end.
pub fn let_go() {
    *loaded() = None;
    give_to_system();
}

/// This C library keeps what was freed until it is told to give it back.
fn give_to_system() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: it takes no pointer and may be called at any time.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// As a person reads it: "e.g." is "for example", and "Main St." a street,
/// while "St. Paul" is a saint. The library spells the first and knows only
/// saints.
fn read_out(text: &str) -> String {
    let text = text.replace("e.g.", "for example").replace("E.g.", "For example").replace("i.e.", "that is");
    let words: Vec<&str> = text.split(' ').collect();
    let named = |word: &str| word.chars().next().is_some_and(|c| c.is_uppercase() || c.is_ascii_digit());
    let read = |(n, word): (usize, &&str)| {
        let before = n > 0 && named(words[n - 1]);
        let after = words.get(n + 1).is_some_and(|w| named(w));
        match word.strip_prefix("St.") {
            Some("") if before && n + 1 == words.len() => "Street.".into(),
            Some(rest) if before && (!after || !rest.is_empty()) => format!("Street{rest}"),
            _ => word.to_string(),
        }
    };
    words.iter().enumerate().map(read).collect::<Vec<_>>().join(" ")
}

fn give_back(speaker: &'static Speaker, session: Session) {
    if let Some(now) = loaded().as_mut() {
        now.used = Instant::now();
        // One of each is enough to begin at once.
        now.ready.retain(|(name, _)| *name != speaker.name);
        now.ready.push((speaker.name, session));
        now.ready.truncate(4);
    }
}

/// Loads what the first sentence would wait for.
pub fn warm_up(speaker: &'static Speaker) {
    let folder = PACKAGE.folder(&env::model_folder());
    if let Ok(session) = session(speaker, &folder) {
        give_back(speaker, session);
    }
}

/// Says one English sentence.
pub fn say(speaker: &'static Speaker, text: &str, emit: Emit) -> Result<(), VoiceError> {
    say_from(&PACKAGE.folder(&env::model_folder()), speaker, text, emit)
}

/// How much sound is in hand before a sentence begins to sound. None on a
/// computer that keeps up. One that was late once waits that much longer the
/// next time, rather than fall silent in the middle of a word.
struct Hand {
    wait: Duration,
    held: Vec<f32>,
    /// When everything given so far will have been heard.
    heard: Option<Instant>,
    /// How long it was silent in between, all in all.
    late: Duration,
}

/// What the sentences before have taught.
static WAIT: Mutex<Duration> = Mutex::new(Duration::ZERO);
const LONGEST_WAIT: Duration = Duration::from_millis(600);

impl Hand {
    fn new(wait: Duration) -> Hand {
        Hand { wait, held: Vec::new(), heard: None, late: Duration::ZERO }
    }

    /// The sound to give now, if any; `last`: there is no more.
    fn give(&mut self, rate: u32, sound: &[f32], last: bool, now: Instant) -> Option<Vec<f32>> {
        self.held.extend_from_slice(sound);
        let long = Duration::from_secs_f64(self.held.len() as f64 / f64::from(rate.max(1)));
        if self.held.is_empty() || (self.heard.is_none() && !last && long < self.wait) {
            return None;
        }
        if let Some(heard) = self.heard {
            // All of it together would have had to be in hand at the start.
            self.late += now.saturating_duration_since(heard);
        }
        self.heard = Some(self.heard.map_or(now, |heard| heard.max(now)) + long);
        Some(std::mem::take(&mut self.held))
    }

    /// It was taken only now: who plays it may have paused.
    fn taken(&mut self, now: Instant) {
        self.heard = self.heard.map(|heard| heard.max(now));
    }

    /// The wait of the next sentence.
    fn next(&self) -> Duration {
        let less = if self.late.is_zero() { self.wait * 4 / 5 } else { self.wait + self.late };
        if less < Duration::from_millis(10) { Duration::ZERO } else { less.min(LONGEST_WAIT) }
    }
}

fn say_from(folder: &Path, speaker: &'static Speaker, text: &str, emit: Emit) -> Result<(), VoiceError> {
    let session = session(speaker, folder)?;
    let rate = session.sample_rate();
    let text = read_out(text);
    let mut pieces = session.stream(&text).map_err(|e| damaged(folder, e))?;
    let mut hand = Hand::new(*WAIT.lock().unwrap_or_else(|p| p.into_inner()));
    loop {
        let (sound, last): (Vec<f32>, bool) = match pieces.next() {
            Some(Ok(sound)) => (sound.iter().map(|s| s.clamp(-1.0, 1.0)).collect(), false),
            Some(Err(error)) => return Err(damaged(folder, error)),
            None => (Vec::new(), true),
        };
        let goes_on = hand.give(rate, &sound, last, Instant::now()).is_none_or(|sound| emit(rate, &sound));
        hand.taken(Instant::now());
        if last {
            *WAIT.lock().unwrap_or_else(|p| p.into_inner()) = hand.next();
            drop(pieces);
            give_back(speaker, session);
            return Ok(());
        }
        if !goes_on {
            // The library makes up to 1.3 s of sound in one go and cannot be
            // stopped in it. Nobody waits for that: the next sentence takes
            // another session.
            spawn("voice-stops", move || {
                drop(pieces);
                give_back(speaker, session);
            });
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_computer_has_more_in_hand_the_next_time() {
        let (begin, ms) = (Instant::now(), Duration::from_millis);
        let tenth = [0.1f32; 100];
        // It keeps up: everything goes out at once, and nothing is learned.
        let mut hand = Hand::new(Duration::ZERO);
        for n in 0..5 {
            assert_eq!(hand.give(1000, &tenth, false, begin + ms(50 * n)).map(|s| s.len()), Some(100));
        }
        assert_eq!(hand.next(), Duration::ZERO);
        // The second piece comes 150 ms too late, the third 50.
        let mut hand = Hand::new(Duration::ZERO);
        assert!(hand.give(1000, &tenth, false, begin).is_some());
        assert!(hand.give(1000, &tenth, false, begin + ms(250)).is_some());
        assert!(hand.give(1000, &tenth, false, begin + ms(400)).is_some());
        assert_eq!(hand.next(), ms(200));
        // So the next sentence begins with 200 ms in hand, and unlearns it slowly.
        let mut hand = Hand::new(ms(200));
        assert!(hand.give(1000, &tenth, false, begin).is_none());
        assert_eq!(hand.give(1000, &tenth, false, begin + ms(150)).map(|s| s.len()), Some(200));
        assert!(hand.give(1000, &tenth, false, begin + ms(340)).is_some());
        assert_eq!(hand.next(), ms(160));
        // A short one is not kept back, and a pause of the player is no delay.
        let mut hand = Hand::new(ms(200));
        assert_eq!(hand.give(1000, &tenth, false, begin), None);
        assert_eq!(hand.give(1000, &[], true, begin).map(|s| s.len()), Some(100));
        hand.taken(begin + ms(5000));
        assert!(hand.give(1000, &tenth, true, begin + ms(5000)).is_some());
        assert_eq!(hand.next(), ms(160));
    }

    #[test]
    fn short_forms_are_read_as_a_person_does() {
        assert_eq!(read_out("Try another, e.g. Maeve (i.e., a British one)."), "Try another, for example Maeve (that is, a British one).");
        assert_eq!(read_out("Dr. Lee lives on Main St., near 5th St. in town."), "Dr. Lee lives on Main Street, near 5th Street in town.");
        assert_eq!(read_out("It is on Main St."), "It is on Main Street.");
        assert_eq!(read_out("Visit St. Paul, or fly to St. Louis."), "Visit St. Paul, or fly to St. Louis.");
        assert_eq!(read_out("Nothing  here."), "Nothing  here.");
    }
}
