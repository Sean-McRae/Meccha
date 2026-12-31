//! Meccha's own voice, heard by Meccha's own ears: how many words a machine
//! makes out, next to this computer's own voice, how soon the first sound is
//! there, and how fast it speaks while the recognizer works beside it.
//!
//! Only where `MECCHA_OWN_VOICE_TEST` names a folder: it fetches the voice
//! and the speech model, and leaves the sounds there to be listened to.

use meccha_voice::features::RATE;
use meccha_voice::sound::Resampler;
use meccha_voice::talk::mouth::{as_wave, Chosen, Mouth, System};
use meccha_voice::talk::natural;
use meccha_voice::vad::FRAME;
use meccha_voice::{aloud, Download, DownloadEvent, Readiness, Scribe, Voice};
use std::path::Path;
use std::time::Instant;

/// A name, what is written, and what may be heard of it.
const TEXTS: &[(&str, &str, &[&str])] = &[
    ("yes", "Yes.", &["Yes"]),
    ("done", "Done. All the tests pass.", &["Done. All the tests pass."]),
    ("question", "The page is open. Shall I fill in the form, or do you want to look at it first?", &["The page is open. Shall I fill in the form, or do you want to look at it first?"]),
    ("numbers", "I changed 42 files, and 1,250 tests pass in 3.5 seconds.", &["I changed 42 files, and 1,250 tests pass in 3.5 seconds.", "I changed 42 files, and 1250 tests pass in 3.5 seconds.", "I changed forty two files, and one thousand two hundred and fifty tests pass in three point five seconds."]),
    ("time", "The meeting is on March 3rd at 9:45, in room 12.", &["The meeting is on March 3rd at 9:45 in room 12", "The meeting is on March third at nine forty five in room twelve"]),
    ("price", "It costs $29.99, which is 15% less than last week.", &["It costs $29.99, which is 15% less than last week.", "It costs twenty nine dollars and ninety nine cents, which is fifteen percent less than last week."]),
    ("file", "The mistake was in `src/voice_mode/settings.json`, on line 7.", &["The mistake was in settings.json on line 7", "The mistake was in settings dot json on line seven", "The mistake was in settings dot J S O N on line 7"]),
    ("short", "Dr. Lee lives on Main St., e.g. near the old U.S. post office.", &["Dr. Lee lives on Main St, e.g. near the old U.S. post office", "Doctor Lee lives on Main Street, for example near the old US post office", "Dr. Lee lives on Main Street, e.g., near the old US post office", "Doctor Lee lives on Main Street, for example near the old U S post office"]),
    ("link", "Open https://example.com/docs, then write to support@example.com.", &["Open example.com, then write to support@example.com", "Open example dot com then write to support at example dot com"]),
    ("paragraph", "The build failed because a comma was missing in the settings, so I put it back and started it again. While it runs, I looked at the two reports you sent me. They agree on almost everything, but the second one counts the visitors of the last week twice. I would correct that first, because every number after it depends on it. It takes about ten minutes, and nothing you have open is touched.", &["The build failed because a comma was missing in the settings, so I put it back and started it again. While it runs, I looked at the two reports you sent me. They agree on almost everything, but the second one counts the visitors of the last week twice. I would correct that first, because every number after it depends on it. It takes about ten minutes, and nothing you have open is touched."]),
];

fn words(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// How many words are wrong, missing or too many, and of how many.
fn wrong(said: &str, heard: &str) -> (usize, usize) {
    let (said, heard) = (words(said), words(heard));
    let mut row: Vec<usize> = (0..=heard.len()).collect();
    for word in &said {
        let mut before = row[0];
        row[0] += 1;
        for (n, other) in heard.iter().enumerate() {
            let change = before + usize::from(word != other);
            before = row[n + 1];
            row[n + 1] = change.min(row[n] + 1).min(row[n + 1] + 1);
        }
    }
    (row[heard.len()], said.len())
}

/// What a recognizer writes down of it.
fn hear(ears: &mut Scribe, rate: u32, sound: &[f32]) -> String {
    let silence = vec![0.0; rate as usize / 2];
    let mut slower = Resampler::between(rate, RATE as u32);
    let mut heard = slower.push(&[&silence[..], sound, &silence[..]].concat());
    heard.extend(slower.finish());
    heard.resize(heard.len().div_ceil(FRAME) * FRAME, 0.0);
    let speech: Vec<bool> = heard.chunks_exact(FRAME).map(|f| (ears.detector)(f) > 0.3).collect();
    ears.listener.transcribe(&heard, &speech).expect("it is heard").iter().map(|w| w.text.as_str()).collect::<String>().trim().to_string()
}

/// Megabytes of memory this program holds now.
fn memory() -> u64 {
    let pid = std::process::id().to_string();
    let (program, args) = if cfg!(windows) {
        ("powershell", vec!["-NoProfile".into(), "-Command".into(), format!("[int]((Get-Process -Id {pid}).WorkingSet64 / 1024)")])
    } else {
        ("ps", vec!["-o".into(), "rss=".into(), "-p".into(), pid])
    };
    let out = std::process::Command::new(program).args(args).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse::<u64>().unwrap() / 1024
}

struct Said {
    rate: u32,
    sound: Vec<f32>,
    /// Milliseconds to the first sound of each sentence.
    first: Vec<f64>,
    took: f64,
}

/// As Meccha says a text: sentence by sentence.
fn say(mouth: &mut dyn Mouth, text: &str) -> Said {
    let mut said = Said { rate: 0, sound: Vec::new(), first: Vec::new(), took: 0.0 };
    for sentence in aloud::sentences(&aloud::markdown::blocks(text), Some("en"), false) {
        let (began, mut first) = (Instant::now(), None);
        mouth
            .say(&sentence.say, sentence.language, &mut |rate, sound| {
                first.get_or_insert_with(|| began.elapsed().as_secs_f64() * 1000.0);
                said.rate = rate;
                said.sound.extend_from_slice(sound);
                true
            })
            .expect("it speaks");
        said.first.extend(first);
        said.took += began.elapsed().as_secs_f64();
    }
    said
}

fn middle_and_worst(mut of: Vec<f64>) -> (f64, f64) {
    of.sort_by(f64::total_cmp);
    (of[of.len() / 2], of[of.len() - 1])
}

async fn fetched(mut download: Download) {
    let mut last = None;
    while let Some(event) = download.next().await {
        last = Some(event);
    }
    assert_eq!(last, Some(DownloadEvent::Done));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_it_says_is_understood_and_comes_soon() {
    let Ok(folder) = std::env::var("MECCHA_OWN_VOICE_TEST") else { return println!("not run: MECCHA_OWN_VOICE_TEST is not set") };
    let voice = Voice::new();
    if voice.readiness() != Readiness::Ready {
        fetched(voice.download()).await;
    }
    if !natural::installed() {
        fetched(natural::download()).await;
    }
    assert!(natural::installed());
    let (ours, share) = tokio::task::spawn_blocking(move || listen(&voice, Path::new(&folder))).await.unwrap();
    assert!(ours.0 * 100 <= ours.1 * 5, "{} of {} words are not understood", ours.0, ours.1);
    assert!(share >= 1.5, "with the recognizer beside it, it speaks {share:.1} times as fast as a person listens");
}

fn listen(voice: &Voice, folder: &Path) -> ((usize, usize), f64) {
    std::fs::create_dir_all(folder).unwrap();
    let mut ears = voice.scribe(Some("en".into())).unwrap_or_else(|why| panic!("{why:?}"));
    hear(&mut ears, 16_000, &vec![0.01; 160_000]);
    let ears_only = memory();
    let began = Instant::now();
    let mut own = Chosen::of(natural::DEFAULT, 1.0);
    own.warm_up();
    println!("| ready to speak after {} ms |", began.elapsed().as_millis());
    say(&mut own, TEXTS[9].1);
    let both = memory();
    natural::let_go();
    println!("| memory: the recognizer {ears_only} MB, the voice as well {both} MB, the voice let go {} MB |", memory());
    let mut cold = Vec::new();
    let mut warm = Vec::new();
    for _ in 0..5 {
        natural::let_go();
        cold.extend(say(&mut own, "Yes.").first);
        natural::let_go();
        own.warm_up();
        warm.extend(say(&mut own, "Yes.").first);
    }
    println!("| first sound after it was let go: loaded only then {:.0} ms, worst {:.0} | loaded beforehand {:.0} ms, worst {:.0} |", middle_and_worst(cold.clone()).0, middle_and_worst(cold).1, middle_and_worst(warm.clone()).0, middle_and_worst(warm).1);
    let mut all = Vec::new();
    for (whose, mouth) in [("Everly", &mut own as &mut dyn Mouth), ("system", &mut System::new())] {
        let (mut bad, mut of, mut first, mut long, mut took) = (0, 0, Vec::new(), 0.0, 0.0);
        for (name, text, heard_as) in TEXTS {
            let said = say(mouth, text);
            std::fs::write(folder.join(format!("{whose}-{name}.wav")), as_wave(said.rate, &said.sound)).unwrap();
            let heard = hear(&mut ears, said.rate, &said.sound);
            let (wrong, words) = heard_as.iter().map(|right| wrong(right, &heard)).min_by_key(|(wrong, _)| *wrong).unwrap();
            println!("{whose} {name}: {wrong} of {words} wrong | {heard}");
            bad += wrong;
            of += words;
            first.extend(said.first);
            long += said.sound.len() as f64 / f64::from(said.rate);
            took += said.took;
        }
        let (typical, worst) = middle_and_worst(first);
        println!("| {whose} | {bad} of {of} words wrong | first sound {typical:.0} ms, worst {worst:.0} | {:.1} times real time |", long / took);
        all.push((bad, of));
    }
    assert_eq!(own.who(), "Everly");

    // Cut off in the middle, and gone on with after a moment.
    let text = "I looked at both reports, and the second one counts the visitors twice.";
    let mut cut = Vec::new();
    let (mut free, mut next) = (Vec::new(), Vec::new());
    for part in 2..7 {
        cut.clear();
        let mut ended = Instant::now();
        own.say(text, "en", &mut |_, sound| {
            cut.extend_from_slice(sound);
            ended = Instant::now();
            cut.len() < 24_000 * part / 3
        })
        .unwrap();
        free.push(ended.elapsed().as_secs_f64() * 1000.0);
        next.extend(say(&mut own, "All right.").first);
    }
    let (free, next) = (middle_and_worst(free), middle_and_worst(next));
    println!("| told to stop, it is free after {:.0} ms, worst {:.0} | first sound of what it says then {:.0} ms, worst {:.0} |", free.0, free.1, next.0, next.1);
    cut.extend(vec![0.0; 24_000]);
    cut.extend(say(&mut own, "As I was saying, the second one counts the visitors twice.").sound);
    std::fs::write(folder.join("Everly-cut.wav"), as_wave(24_000, &cut)).unwrap();
    let mut fast = Chosen::of(natural::DEFAULT, 1.4);
    let said = say(&mut fast, TEXTS[2].1);
    std::fs::write(folder.join("Everly-faster.wav"), as_wave(said.rate, &said.sound)).unwrap();
    let heard = hear(&mut ears, said.rate, &said.sound);
    println!("1.4 times as fast: {:?} wrong | {heard}", wrong(TEXTS[2].2[0], &heard));

    // Is a letter swallowed, or not heard?
    for text in ["It costs $29.99.", "It costs twenty dollars.", "It costs nine dollars.", "That costs a lot.", "He costs us time.", "It lasts two days, and she lists ten names."] {
        for name in ["Everly", "Maeve", "Zoey"] {
            let said = say(&mut Chosen::of(name, 1.0), text);
            println!("{name} says {text:?} | {}", hear(&mut ears, said.rate, &said.sound));
        }
    }

    // The recognizer writes down a long text over and over meanwhile.
    let long = say(&mut own, TEXTS[9].1);
    let speaks = std::thread::spawn(move || {
        let (mut first, mut slowest) = (Vec::new(), f64::MAX);
        // Somebody listens to the long one from its first sound on: how long
        // is it silent where it should go on?
        for _ in 0..3 {
            let (mut began, mut given, mut gaps) = (None::<Instant>, 0.0, Vec::new());
            for sentence in aloud::sentences(&aloud::markdown::blocks(TEXTS[9].1), Some("en"), false) {
                let mut of_it = 0.0;
                own.say(&sentence.say, "en", &mut |rate, sound| {
                    let late = began.get_or_insert_with(Instant::now).elapsed().as_secs_f64() - given;
                    if late > 0.01 {
                        gaps.push(format!("{:.0} ms after {of_it:.2} s of a sentence", late * 1000.0));
                    }
                    let long = sound.len() as f64 / f64::from(rate);
                    of_it += long;
                    given += long + late.max(0.0);
                    true
                })
                .unwrap();
            }
            println!("| a paragraph of {given:.0} s beside the recognizer | gaps: {gaps:?} |");
        }
        for (_, text, _) in TEXTS.iter().chain(TEXTS) {
            let said = say(&mut own, text);
            first.extend(said.first);
            slowest = slowest.min(said.sound.len() as f64 / f64::from(said.rate) / said.took);
        }
        (first, slowest)
    });
    let mut rounds = 0;
    while !speaks.is_finished() {
        hear(&mut ears, long.rate, &long.sound);
        rounds += 1;
    }
    let (first, slowest) = speaks.join().unwrap();
    let (typical, worst) = middle_and_worst(first);
    println!("| Everly beside the recognizer ({rounds} rounds of it) | first sound {typical:.0} ms, worst {worst:.0} | slowest {slowest:.1} times real time |");
    (all[0], slowest)
}
