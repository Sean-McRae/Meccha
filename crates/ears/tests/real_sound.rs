//! Real programs that play real sound, on the machine this runs on. Only
//! where `MECCHA_EARS_TEST` is set (`.github/workflows/ears.yml`): never on a
//! person's computer.

mod common;

use common::{follow, hear, how_fast, play, red, slips, steady, strength, tone, wanted, wav, Player};
use meccha_ears::{letters, say, Listening, Options, Step, Target, Written, RATE};
use meccha_voice::live::{Along, Dictation, Listener, Timed, Upto, SPEECH};
use meccha_voice::vad::FRAME;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// So long to listen to a tone. On macOS a tap may give zeros for some
/// seconds until Meccha makes a new one (`Trust` in mac.rs).
fn long(seconds: f64) -> f64 {
    if cfg!(target_os = "macos") { seconds + 8.0 } else { seconds }
}

fn program(name: &str) -> Target {
    Target::Program { name: name.into(), pid: None }
}

#[test]
fn all_that_plays_is_heard_in_time() {
    if !wanted() {
        return;
    }
    let mut ears = meccha_ears::open(&Target::Everything).unwrap();
    let quiet = hear(ears.as_mut(), 1.0);
    let clock = quiet.len() as f64 / 2.0 / RATE as f64;
    println!("one second of nothing: {clock:.2} s, {:.0} dB", strength(&quiet, 440.0));
    assert!((0.7..1.1).contains(&clock), "silence passes too: {clock}");
    let _player = play(&tone(440.0, long(6.0) as f32), "EarsAlpha");
    let sound = hear(ears.as_mut(), long(6.0));
    let (plays, other) = (steady(&sound, 440.0), steady(&sound, 700.0));
    // Where samples are missing a tone spreads over all pitches: as much at
    // those that nobody plays either.
    let spread = [180.0, 620.0, 960.0].map(|hz| steady(&sound, hz)).into_iter().fold(-120.0, f32::max);
    println!("440 Hz: {plays:.1} dB, 700 Hz: {other:.1} dB, where nobody plays: {spread:.1} dB, {}, programs: {:?}", slips(&sound, 440.0), meccha_ears::running());
    if plays <= -30.0 || other >= -80.0 {
        println!("kept at {}", red("all-that-plays", &sound).display());
    }
    assert!(plays > -30.0);
    assert!(other < plays - 60.0 && (other < -80.0 || other < spread + 6.0), "700 Hz is in it, which nobody plays: {other:.1} dB, and {spread:.1} dB where nothing is");
}

/// Two at once: only the one that was asked for is heard, by its name and by
/// its process, also when it starts after the listening did.
#[test]
fn one_program_is_heard_without_the_other() {
    if !wanted() {
        return;
    }
    let (low, high) = (tone(500.0, 60.0), tone(1300.0, 60.0));
    let _other = play(&high, "EarsBeta");
    // Windows' player is PowerShell for both: there only the process tells.
    let named = !cfg!(windows);
    let mut before = named.then(|| meccha_ears::open(&program("EarsAlpha")).unwrap());
    if let Some(ears) = &mut before {
        let nothing = hear(ears.as_mut(), 1.5);
        assert_eq!(ears.open(), Some(false));
        assert!(strength(&nothing, 1300.0) < -80.0, "the other one is not heard");
    }
    let one = play(&low, "EarsAlpha");
    if let Some(ears) = &mut before {
        let sound = hear(ears.as_mut(), long(5.0));
        println!("by name: 500 Hz {:.1} dB, the other's 1300 Hz {:.1} dB", steady(&sound, 500.0), steady(&sound, 1300.0));
        assert!(steady(&sound, 500.0) > -30.0 && steady(&sound, 1300.0) < -80.0);
        assert_eq!(ears.open(), Some(true));
    }
    std::thread::sleep(Duration::from_secs(if named { 0 } else { 4 }));
    let mut ears = meccha_ears::open(&Target::Own { name: "it".into(), pid: one.pid() }).unwrap();
    let mut all = meccha_ears::open(&Target::Everything).unwrap();
    let sound = hear(ears.as_mut(), long(3.0));
    println!("by process: 500 Hz {:.1} dB, the other's 1300 Hz {:.1} dB", steady(&sound, 500.0), steady(&sound, 1300.0));
    assert!(steady(&sound, 500.0) > -30.0 && steady(&sound, 1300.0) < -80.0);
    let both = hear(all.as_mut(), long(2.0));
    assert!(strength(&both, 500.0) > -30.0 && strength(&both, 1300.0) > -30.0, "both do play");
}

/// How long it takes from a sound's beginning until it is heard here.
#[cfg(target_os = "linux")]
#[test]
fn the_delay_is_short() {
    use std::io::Write;
    if !wanted() {
        return;
    }
    let mut c = Command::new("pacat");
    c.args(["--playback", "--raw", "--format=float32le", "--rate=48000", "--channels=2", "--latency-msec=20", "--client-name=EarsDelay"]);
    let mut player = Player(c.stdin(Stdio::piped()).spawn().unwrap());
    let mut to = player.0.stdin.take().unwrap();
    let options = Options { words: false, keep: None, scratch: std::env::temp_dir() };
    let ears = Listening::start(program("EarsDelay"), options, Box::new(|| unreachable!())).unwrap();
    assert!(ears.until_open(Duration::from_secs(60)));
    let known = follow(&ears);
    let mut delays = Vec::new();
    for _ in 0..8 {
        let write = |to: &mut std::process::ChildStdin, value: f32, ms: usize| {
            for i in 0..ms / 10 {
                let part: Vec<u8> = (0..480).flat_map(|k| [(((i * 480 + k) as f32) * 0.06).sin() * value; 2]).flat_map(f32::to_le_bytes).collect();
                to.write_all(&part).unwrap();
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        write(&mut to, 0.0, 700);
        let began = Instant::now();
        let heard = ears.last_heard();
        std::thread::scope(|s| {
            s.spawn(|| write(&mut to, 0.4, 400));
            while ears.last_heard() == heard && began.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(1));
            }
            delays.push(began.elapsed().as_millis());
        });
    }
    delays.sort();
    println!("from the program's sound to being heard: {delays:?} ms");
    assert!(delays[4] < 400);
    assert!(how_fast(&known) < 50.0);
}

/// The same where no player takes sound piece by piece: from the moment a
/// program says "play" until it is heard, what the player itself takes to
/// begin included.
#[cfg(any(windows, target_os = "macos"))]
#[test]
fn the_delay_is_short() {
    use std::io::BufRead;
    if !wanted() {
        return;
    }
    let file = tone(800.0, 0.3);
    let file = file.display();
    let script = if cfg!(windows) {
        format!("$p = New-Object Media.SoundPlayer '{file}'; $p.Load(); 1..8 | % {{ Start-Sleep -m 900; [Console]::WriteLine([DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()); $p.Play() }}; Start-Sleep 2")
    } else {
        format!("ObjC.import('AppKit'); const out = $.NSFileHandle.fileHandleWithStandardOutput; delay(2); for (let i = 0; i < 8; i++) {{ const s = $.NSSound.alloc.initWithContentsOfFileByReference('{file}', false); delay(0.9); out.writeData($(Date.now() + '\\n').dataUsingEncoding(4)); s.play; delay(0.5) }}")
    };
    let mut c = Command::new(if cfg!(windows) { "powershell" } else { "osascript" });
    c.args(if cfg!(windows) { ["-NoProfile", "-Command"].as_slice() } else { &["-l", "JavaScript", "-e"] }).arg(script);
    let mut player = Player(c.stdout(Stdio::piped()).spawn().unwrap());
    let options = Options { words: false, keep: None, scratch: std::env::temp_dir() };
    let asked = Instant::now();
    let ears = Listening::start(Target::Own { name: "it".into(), pid: player.pid() }, options, Box::new(|| unreachable!())).unwrap();
    assert!(ears.until_open(Duration::from_secs(60)));
    println!("open after {} ms", asked.elapsed().as_millis());
    let known = follow(&ears);
    let mut delays = Vec::new();
    for line in std::io::BufReader::new(player.0.stdout.take().unwrap()).lines() {
        let Ok(said) = line.unwrap().trim().parse::<u128>() else { continue };
        let (before, began) = (ears.last_heard(), Instant::now());
        while ears.last_heard() == before && began.elapsed() < Duration::from_millis(1200) {
            std::thread::sleep(Duration::from_millis(1));
        }
        delays.push(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() - said);
    }
    println!("one after another: {delays:?} ms, sound open: {:?}", meccha_ears::running().map(|r| r.into_iter().filter(|r| r.playing).collect::<Vec<_>>()));
    delays.sort();
    println!("from \"play\" to being heard: {delays:?} ms");
    assert!(delays.len() == 8 && delays[4] < 500);
    assert!(how_fast(&known) < 50.0);
}

/// A program that is started while Meccha listens for it already: how much
/// of its first sound is missed. That begins with 0.2 s of one pitch.
#[test]
fn a_new_program_is_heard_from_its_beginning() {
    if !wanted() {
        return;
    }
    let turn = std::f32::consts::TAU / RATE as f32;
    let file = wav("begins", (0..RATE as usize * 2).map(move |i| (i as f32 * turn * if i < RATE as usize / 5 { 500.0 } else { 700.0 }).sin() * 0.3));
    // Windows' player has the name of PowerShell.
    let name = if cfg!(windows) { "powershell" } else { "EarsNew" };
    // Another one plays all the time and is not heard.
    let _other = (!cfg!(windows)).then(|| play(&tone(1300.0, 60.0), "EarsBeta"));
    std::thread::sleep(Duration::from_secs(1));
    let mut ears = meccha_ears::open(&program(name)).unwrap();
    let mut missed = Vec::new();
    for _ in 0..4 {
        let _rest = hear(ears.as_mut(), 2.0);
        // Until it ends by itself: the first start of a program can take long.
        let (mut one, began, mut sound) = (play(&file, name), Instant::now(), Vec::new());
        while one.0.try_wait().unwrap().is_none() && began.elapsed() < Duration::from_secs(30) {
            sound.extend(hear(ears.as_mut(), 0.1));
        }
        sound.extend(hear(ears.as_mut(), 0.6));
        let ran = began.elapsed().as_secs_f64();
        // In pieces of 10 ms, by which of the two is stronger.
        let piece = RATE as usize / 50;
        let loud = |part: &[f32], hz: f32| {
            let (re, im) = part.chunks_exact(2).enumerate().fold((0.0, 0.0), |(re, im), (i, f)| (re + f[0] * (i as f32 * turn * hz).cos(), im + f[0] * (i as f32 * turn * hz).sin()));
            (re * re + im * im).sqrt() / (part.len() / 2) as f32
        };
        let first = sound.chunks_exact(piece).filter(|p| loud(p, 500.0) > 0.05 && loud(p, 500.0) > loud(p, 700.0)).count() as i32;
        let all = sound.chunks_exact(piece).filter(|p| loud(p, 500.0).max(loud(p, 700.0)) > 0.05).count() as i32;
        assert!(steady(&sound, 1300.0) < -60.0, "the other one is not heard: {:.0} dB", steady(&sound, 1300.0));
        let from = sound.chunks_exact(piece).position(|p| loud(p, 500.0).max(loud(p, 700.0)) > 0.05).unwrap_or(0) as f64 / 100.0;
        println!("the first pitch was heard for {} ms of 200, all of it for {} ms of 2000, from {from:.2} s on of {ran:.2} s, {:?}", first * 10, all * 10, ears.doubt().map(|d| d.why));
        missed.push(if all == 0 { 2000 } else { (200 - first * 10).max(2000 - all * 10) });
    }
    missed.sort();
    println!("missed of a beginning: {missed:?} ms");
    // Windows tells of a new program only when it is looked for.
    assert!(cfg!(windows) || missed[2] <= if cfg!(target_os = "macos") { 60 } else { 200 }, "{missed:?}");
}

/// A made-up microphone that is the default and hears a tone: it never comes
/// in, whatever is listened to.
#[cfg(target_os = "linux")]
#[test]
fn a_microphone_is_never_heard() {
    if !wanted() {
        return;
    }
    let pactl = |args: &[&str]| {
        let out = Command::new("pactl").args(args).output().unwrap();
        assert!(out.status.success(), "pactl {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let speaker = pactl(&["get-default-sink"]);
    pactl(&["load-module", "module-null-sink", "sink_name=room"]);
    pactl(&["set-default-sink", &speaker]);
    let mut c = Command::new("paplay");
    let _voice = Player(c.args(["--device=room", "--client-name=EarsRoom"]).arg(tone(2100.0, 25.0)).spawn().unwrap());
    pactl(&["load-module", "module-remap-source", "master=room.monitor", "source_name=microphone"]);
    pactl(&["set-default-source", "microphone"]);
    // It does record: the tone is there for a program that opens it.
    let mut there = -200.0;
    for _ in 0..4 {
        let taken = Command::new("timeout").args(["3", "parecord", "--latency-msec=50", "--device=microphone", "--raw", "--format=float32le", "--rate=48000", "--channels=2"]).output().unwrap().stdout;
        let taken: Vec<f32> = taken.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        there = strength(&taken, 2100.0);
        if there > -30.0 {
            break;
        }
    }
    assert!(there > -30.0, "the microphone of this test hears the tone: {there:.0} dB, {}", pactl(&["list", "short", "sources"]));
    let mut ears = meccha_ears::open(&Target::Everything).unwrap();
    let sound = hear(ears.as_mut(), 3.0);
    println!("the microphone's tone in what is heard: {:.0} dB", strength(&sound, 2100.0));
    assert!(strength(&sound, 2100.0) < -80.0);
    assert!(meccha_ears::open(&program("microphone")).unwrap().open() == Some(false));
}

/// Words apart from what was said, as a share of it.
fn wrong(said: &str, heard: &str) -> f64 {
    let words = |t: &str| t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect::<Vec<_>>();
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
    row[heard.len()] as f64 / said.len().max(1) as f64
}

/// Speech of a program is written down with its times while music plays in
/// another. `MECCHA_EARS_SPEECH` is a WAV file, `MECCHA_EARS_TEXT` what is
/// said in it; the speech model is fetched when it is not there.
#[test]
fn speech_becomes_timed_lines() {
    let (Some(file), Ok(text)) = (std::env::var_os("MECCHA_EARS_SPEECH").map(PathBuf::from), std::env::var("MECCHA_EARS_TEXT")) else { return println!("not run: no speech was given") };
    let voice = meccha_voice::Voice::new();
    if voice.readiness() != meccha_voice::Readiness::Ready {
        fetch(&voice);
    }
    let _music = play(&tone(300.0, 120.0), "EarsBeta");
    let (scribes, passes) = (voice.clone(), Passes::default());
    let clocked = passes.clone();
    let kept = std::env::temp_dir().join("meccha-ears-kept.wav");
    let options = Options { words: true, keep: Some(kept.clone()), scratch: std::env::temp_dir() };
    let one = play(&later(&file, 3), "EarsAlpha");
    let asked = Instant::now();
    let ears = Arc::new(Listening::start(Target::Own { name: "it".into(), pid: one.pid() }, options, Box::new(move || scribes.scribe(None).map(|s| meccha_voice::Scribe { listener: Box::new(Clocked { listener: s.listener, hurry: false, passes: clocked }), ..s }))).unwrap());
    assert!(ears.until_open(Duration::from_secs(60)));
    println!("open after {} ms", asked.elapsed().as_millis());
    let seen = read_along(&ears);
    let last: String = text.split_whitespace().rev().take(2).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" ");
    ears.eager(true);
    let began = Instant::now();
    while !ears.said(&last) && began.elapsed() < Duration::from_secs(90) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let waited = ears.quiet_for();
    ears.eager(false);
    let late = ears.late();
    let heard = ears.heard(Duration::from_secs(60), &AtomicBool::new(false));
    println!("waited for {last:?}: known {waited:?} s after the sound ended, {:.1} s after it began\n{}", began.elapsed().as_secs_f64(), say::told(&heard, "it"));
    let all: String = heard.lines.iter().map(|l| l.text.as_str()).chain([heard.unfinished.as_str()]).collect::<Vec<_>>().join(" ");
    let share = wrong(&text, &all);
    println!("words wrong: {:.0}% of {}", share * 100.0, text.split_whitespace().count());
    // What macOS did not pass on cannot be written down; it must be said.
    let holed = cfg!(target_os = "macos") && say::told(&heard, "it").contains("NOT KNOWN");
    assert!(share <= 0.15 || holed, "{all}");
    assert!(matches!(heard.written, Written::Upto(_)));
    assert!(heard.lines.windows(2).all(|w| w[0].at < w[1].at) && (heard.lines.len() > 1 || holed));
    ears.close();
    assert!(!ears.is_on());
    // What was kept is the same sound.
    let again = meccha_watch::watch(&kept, &Default::default()).unwrap();
    assert!(again.text.starts_with("Sound: "), "{}", again.text);
    // How soon each word was there, against its time in the same sound.
    let sound = spoken(&kept);
    let words = dictated(&voice, &sound, None).1;
    let costs = costs(&voice, &sound);
    let slower = slower(&passes.lock().unwrap(), &costs);
    println!("Meccha says that words come {late:?} s late");
    let real = first_versions("read along, while it was played", &seen.lock().unwrap(), &words);
    for (name, along) in [
        ("read along", Some(Along::default())),
        ("read along, never half words", Some(Along { slow: f64::INFINITY, ..Along::default() })),
        ("read along, half words too", Some(Along { halves: true, ..Along::default() })),
        ("read along, 1 s heard again", Some(Along { near: (125, 31), halves: true, ..Along::default() })),
        ("read along, 6 s heard", Some(Along { near: (187, 93), ..Along::default() })),
    ] {
        let (seen, last) = dictated(&voice, &sound, Some(along));
        first_versions(name, &seen, &last);
        let text: String = last.iter().map(|t| t.word.text.as_str()).collect();
        println!("    in the end {:.0}% of the words are wrong", wrong(&text_of(&words), &text) * 100.0);
    }
    if !cfg!(target_os = "macos") {
        // A word waits for the pass that is under way and for its own, so the
        // limit is what a pass costs here, and what else this machine did
        // meanwhile. No more than twice as much is put down to the machine.
        let limit = 1.5 * at(&costs, 4.0, true) * slower.clamp(1.0, 2.0) + 0.6;
        println!("a word may come {limit:.2} s after it was said on this machine");
        assert!(real < limit, "a word came {real:.1} s after it was said, and on this machine {limit:.1} s is enough");
    }
}

/// Each pass of the recogniser: seconds of sound, in a hurry, seconds it took.
type Passes = Arc<Mutex<Vec<(f64, bool, f64)>>>;

/// The recogniser with a clock.
struct Clocked {
    listener: Box<dyn Listener>,
    hurry: bool,
    passes: Passes,
}

impl Listener for Clocked {
    fn transcribe(&mut self, sound: &[f32], speech: &[bool]) -> Result<Vec<meccha_voice::Word>, meccha_voice::model::Error> {
        let began = Instant::now();
        let words = self.listener.transcribe(sound, speech);
        self.passes.lock().unwrap().push((sound.len() as f64 / 16_000.0, self.hurry, began.elapsed().as_secs_f64()));
        words
    }

    fn times(&self) -> Vec<(f64, f64)> {
        self.listener.times()
    }

    fn live(&self) -> bool {
        self.listener.live()
    }

    fn expect(&mut self, words: &[meccha_voice::Word]) {
        self.listener.expect(words)
    }

    fn hurry(&mut self, on: bool) {
        self.hurry = on;
        self.listener.hurry(on)
    }
}

/// How many times longer the passes took while the sound was played than the
/// same ones take when this machine does nothing else.
fn slower(passes: &[(f64, bool, f64)], costs: &[Cost]) -> f64 {
    let mut times: Vec<f64> = passes.iter().map(|(seconds, hurry, took)| took / at(costs, *seconds, *hurry)).collect();
    times.sort_by(f64::total_cmp);
    let typical = times.get(times.len() / 2).copied().unwrap_or(1.0);
    let each: Vec<String> = passes.iter().map(|(seconds, hurry, took)| format!("{seconds:.1}{} {took:.2}", if *hurry { "" } else { " in full" })).collect();
    println!("while it was played a pass took {typical:.2} times as long as alone; seconds heard and taken: {}", each.join(", "));
    typical
}

/// What a pass over so many seconds costs, as it is and in a hurry.
type Cost = (f64, [f64; 2]);

/// The cost of a pass over other seconds than were measured.
fn at(costs: &[Cost], seconds: f64, hurry: bool) -> f64 {
    let upper = costs.iter().position(|c| c.0 >= seconds).unwrap_or(costs.len() - 1).max(1);
    let (a, b) = (costs[upper - 1], costs[upper]);
    let (low, high) = (a.1[hurry as usize], b.1[hurry as usize]);
    // Less than the shortest one costs as much as that.
    low + (high - low) * ((seconds - a.0) / (b.0 - a.0)).max(0.0)
}

/// What a pass over the last seconds of a sound costs.
fn costs(voice: &meccha_voice::Voice, sound: &[f32]) -> Vec<Cost> {
    let Ok(meccha_voice::Scribe { mut listener, .. }) = voice.scribe(None) else { panic!("the model is here") };
    let end = sound.len() / 2 / FRAME * FRAME;
    println!("{} cores", std::thread::available_parallelism().map_or(0, usize::from));
    let all = [1, 2, 4, 6, 8].map(|seconds| {
        let part = &sound[end.saturating_sub(seconds * 16_000 / FRAME * FRAME)..end];
        let speech = vec![true; part.len() / FRAME];
        let took = [false, true].map(|hurry| {
            listener.hurry(hurry);
            // The second time it has a draft, as it has on the way.
            listener.transcribe(part, &speech).unwrap();
            let began = Instant::now();
            listener.transcribe(part, &speech).unwrap();
            began.elapsed().as_secs_f64()
        });
        println!("    a pass over {seconds} s takes {:.0} ms, in a hurry {:.0} ms", took[0] * 1_000.0, took[1] * 1_000.0);
        (seconds as f64, took)
    });
    all.to_vec()
}

fn text_of(words: &[Timed]) -> String {
    words.iter().map(|t| t.word.text.as_str()).collect()
}

/// Up to which second was heard, and the words that were there then.
type Seen = Vec<(f64, Vec<String>)>;

fn split(text: &str) -> Vec<String> {
    letters(text).split_whitespace().map(str::to_string).collect()
}

fn read_along(ears: &Arc<Listening>) -> Arc<Mutex<Seen>> {
    let seen: Arc<Mutex<Seen>> = Arc::default();
    let (to, by): (_, Weak<Listening>) = (seen.clone(), Arc::downgrade(ears));
    ears.read_along(true);
    ears.follow(Some(Arc::new(move |step: &Step| {
        if let Some(text) = by.upgrade().filter(|_| step.words).map(|e| e.so_far()) {
            to.lock().unwrap().push((step.at, split(&text)));
        }
    })));
    seen
}

/// The typical and the longest time from the end of a word until a first
/// version of it was there, and how many of those were changed later.
fn first_versions(name: &str, seen: &Seen, words: &[Timed]) -> f64 {
    let all: Vec<(String, f64)> = words.iter().flat_map(|t| split(&t.word.text).into_iter().map(|w| (w, t.to))).collect();
    let (mut late, mut other) = (Vec::new(), 0);
    for (n, (word, to)) in all.iter().enumerate() {
        let Some((at, then)) = seen.iter().find(|s| s.1.len() > n) else { continue };
        late.push(at - to);
        // A word more or less before it does not make it another one.
        let same = then[n.saturating_sub(1)..(n + 2).min(then.len())].contains(word);
        if !same {
            println!("    \"{word}\" was at first in: {}", then[n.saturating_sub(4)..].join(" "));
        }
        other += !same as usize;
    }
    late.sort_by(f64::total_cmp);
    let typical = late.get(late.len() / 2).copied().unwrap_or(f64::INFINITY);
    println!("{name}: {} of {} words, typically {typical:.2} s after they were said, at worst {:.2} s; {other} were other ones at first", late.len(), all.len(), late.last().copied().unwrap_or(f64::NAN));
    typical
}

/// The sound of a WAV file of Meccha's as the recogniser takes it.
fn spoken(file: &Path) -> Vec<f32> {
    let bytes = std::fs::read(file).unwrap();
    let data = bytes.windows(4).position(|w| w == b"data").unwrap() + 8;
    let middle: Vec<f32> = bytes[data..].chunks_exact(4).map(|f| (i16::from_le_bytes([f[0], f[1]]) as f32 + i16::from_le_bytes([f[2], f[3]]) as f32) / 65_536.0).collect();
    meccha_voice::sound::Resampler::between(RATE, meccha_voice::features::RATE as u32).push(&middle)
}

/// Writes `sound` down as if it was played just now, on a clock that only
/// the work moves on. Without `along` at the outside: all at once.
fn dictated(voice: &meccha_voice::Voice, sound: &[f32], along: Option<Option<Along>>) -> (Seen, Vec<Timed>) {
    let Ok(meccha_voice::Scribe { mut detector, listener }) = voice.scribe(None) else { panic!("the model is here") };
    let mut dictation = Dictation::new(listener);
    dictation.along = along.flatten();
    let frame = FRAME as f64 / meccha_voice::features::RATE as f64;
    let total = sound.len() / FRAME;
    let (mut now, mut given, mut work, mut passes) = (if along.is_some() { 0.0 } else { f64::INFINITY }, 0, 0.0, 0);
    let (mut seen, mut closed): (Seen, Vec<Timed>) = (Vec::new(), Vec::new());
    while given < total {
        let upto = ((now / frame) as usize).min(total);
        if upto == given {
            now += 0.005;
            continue;
        }
        let began = Instant::now();
        let part = &sound[given * FRAME..upto * FRAME];
        let speech: Vec<bool> = part.chunks_exact(FRAME).map(|f| detector(f) > SPEECH).collect();
        dictation.add(part, &speech);
        given = upto;
        dictation.work().unwrap();
        closed.extend(dictation.take(Upto::Closed).unwrap());
        let took = began.elapsed().as_secs_f64();
        passes += (took > 0.03) as usize;
        work += took;
        now += took;
        seen.push((now, split(&format!("{} {}", text_of(&closed), dictation.unfinished()))));
    }
    closed.extend(dictation.take(Upto::End).unwrap());
    if along.is_some() {
        println!("    {passes} passes of {:.2} s, {:.0}% of the time", work / passes.max(1) as f64, work / (total as f64 * frame) * 100.0);
    }
    (seen, closed)
}

/// A WAV file with silence before it: so its beginning is not missed.
fn later(file: &Path, seconds: usize) -> PathBuf {
    let mut bytes = std::fs::read(file).unwrap();
    let data = bytes.windows(4).position(|w| w == b"data").unwrap();
    let number = |bytes: &[u8], at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    let more = number(&bytes, 28) * seconds;
    let long = bytes.len() - data - 8;
    bytes.splice(data + 8..data + 8, std::iter::repeat_n(0, more));
    bytes[data + 4..data + 8].copy_from_slice(&((long + more) as u32).to_le_bytes());
    let whole = bytes.len() as u32 - 8;
    bytes[4..8].copy_from_slice(&whole.to_le_bytes());
    let path = std::env::temp_dir().join("meccha-ears-speech.wav");
    std::fs::write(&path, bytes).unwrap();
    path
}

fn fetch(voice: &meccha_voice::Voice) {
    let mut download = voice.download();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // `next` only waits on a channel: any small executor does.
        let mut last = None;
        while let Some(event) = block_on(download.next()) {
            last = Some(event);
        }
        let _ = tx.send(last);
    });
    let last = rx.recv_timeout(Duration::from_secs(900)).expect("the model comes in time");
    assert_eq!(last, Some(meccha_voice::DownloadEvent::Done));
}

fn block_on<T>(work: impl std::future::Future<Output = T>) -> T {
    struct Wake(std::thread::Thread);
    impl std::task::Wake for Wake {
        fn wake(self: std::sync::Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = std::sync::Arc::new(Wake(std::thread::current())).into();
    let mut work = std::pin::pin!(work);
    loop {
        if let std::task::Poll::Ready(out) = work.as_mut().poll(&mut std::task::Context::from_waker(&waker)) {
            return out;
        }
        std::thread::park_timeout(Duration::from_millis(100));
    }
}

/// A browser without a window: whether what its page plays can be heard as
/// any program's. `MECCHA_EARS_CHROME` is its file.
#[test]
fn a_page_in_a_hidden_browser_is_heard() {
    let Some(chrome) = std::env::var_os("MECCHA_EARS_CHROME") else { return println!("not run: no browser was given") };
    let page = std::env::temp_dir().join("meccha-ears-page.html");
    let sound = tone(600.0, 60.0);
    std::fs::write(&page, format!("<audio autoplay loop src='file:///{}'></audio>", sound.display().to_string().replace('\\', "/").trim_start_matches('/'))).unwrap();
    let mut c = Command::new(chrome);
    let folder = tempfile::tempdir().unwrap();
    c.args(["--headless=new", "--no-sandbox", "--no-first-run", "--disable-gpu", "--autoplay-policy=no-user-gesture-required", "--remote-debugging-port=0"]);
    c.arg(format!("--user-data-dir={}", folder.path().display())).arg(format!("file:///{}", page.display().to_string().replace('\\', "/").trim_start_matches('/')));
    let browser = Player(c.stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
    let mut ears = meccha_ears::open(&Target::Own { name: "browser".into(), pid: browser.pid() }).unwrap();
    // The first start of a browser takes its time.
    let (mut sound, began) = (Vec::new(), Instant::now());
    while strength(&sound, 600.0) < -40.0 && began.elapsed() < Duration::from_secs(60) {
        sound = hear(ears.as_mut(), 3.0);
    }
    println!("a hidden browser's page: 600 Hz {:.1} dB, sound open: {:?}, programs: {:?}", strength(&sound, 600.0), ears.open(), meccha_ears::running());
    assert!(strength(&sound, 600.0) > -40.0);
}
