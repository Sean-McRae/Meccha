//! Real programs that play real sound, on the machine this runs on. Only
//! where `MECCHA_EARS_TEST` is set (`.github/workflows/ears.yml`): never on a
//! person's computer.

use meccha_ears::{say, Listening, Options, Played, Target, Written, RATE};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

fn wanted() -> bool {
    let yes = std::env::var_os("MECCHA_EARS_TEST").is_some();
    if !yes {
        println!("not run: MECCHA_EARS_TEST is not set");
    }
    yes
}

/// Kills what it holds.
struct Player(Child);

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Player {
    fn pid(&self) -> u32 {
        self.0.id()
    }
}

/// A program of the system that plays a file, under a name where it can.
fn play(file: &Path, name: &str) -> Player {
    let mut c = if cfg!(target_os = "linux") {
        let mut c = Command::new("paplay");
        c.arg(format!("--client-name={name}")).arg(file);
        c
    } else if cfg!(target_os = "macos") {
        // A program of its own name, so that it can be told apart by it.
        let own = std::env::temp_dir().join(name);
        if !own.exists() {
            std::fs::copy("/usr/bin/afplay", &own).unwrap();
            // macOS starts no copy of its own programs under Apple's name.
            assert!(Command::new("codesign").args(["--force", "--sign", "-"]).arg(&own).status().unwrap().success());
        }
        let mut c = Command::new(own);
        c.arg(file);
        c
    } else {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-Command", &format!("(New-Object Media.SoundPlayer '{}').PlaySync()", file.display())]);
        c
    };
    Player(c.stdin(Stdio::null()).stdout(Stdio::null()).spawn().expect("the player starts"))
}

fn wav(name: &str, samples: impl Iterator<Item = f32>) -> PathBuf {
    let path = std::env::temp_dir().join(format!("meccha-ears-{}-{name}.wav", std::process::id()));
    let mut file = meccha_ears::keep::Wav::create(&path).unwrap();
    file.add(&samples.flat_map(|s| [s, s]).collect::<Vec<_>>()).unwrap();
    path
}

fn tone(hz: f32, seconds: f32) -> PathBuf {
    wav(&format!("{hz}-{seconds}"), (0..(RATE as f32 * seconds) as usize).map(move |i| (i as f32 * hz * std::f32::consts::TAU / RATE as f32).sin() * 0.3))
}

/// How strong one pitch is in each tenth of a second, in dB below full, the
/// weakest first.
fn strengths(sound: &[f32], hz: f32) -> Vec<f32> {
    let turn = hz * std::f32::consts::TAU / RATE as f32;
    let left: Vec<f32> = sound.chunks_exact(2).map(|f| f[0]).collect();
    let mut all: Vec<f32> = left
        .chunks_exact(RATE as usize / 10)
        .map(|part| {
            // Faded in and out, or a loud pitch would seem to hold others.
            let fade = |i: usize| 1.0 - (i as f32 * std::f32::consts::TAU / part.len() as f32).cos();
            let (re, im) = part.iter().enumerate().fold((0.0, 0.0), |(re, im), (i, s)| (re + s * fade(i) * (i as f32 * turn).cos(), im + s * fade(i) * (i as f32 * turn).sin()));
            20.0 * (2.0 * (re * re + im * im).sqrt() / part.len() as f32).max(1e-6).log10()
        })
        .collect();
    all.sort_by(f32::total_cmp);
    all
}

/// At its strongest.
fn strength(sound: &[f32], hz: f32) -> f32 {
    strengths(sound, hz).last().copied().unwrap_or(-120.0)
}

/// Most of the time: a sound that begins holds every pitch for a moment.
fn steady(sound: &[f32], hz: f32) -> f32 {
    let all = strengths(sound, hz);
    all.get(all.len() / 2).copied().unwrap_or(-120.0)
}

fn hear(source: &mut dyn Played, seconds: f64) -> Vec<f32> {
    let (mut all, until) = (Vec::new(), Instant::now() + Duration::from_secs_f64(seconds));
    while Instant::now() < until {
        all.extend(source.read().unwrap());
    }
    all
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
    let _player = play(&tone(440.0, 6.0), "EarsAlpha");
    let sound = hear(ears.as_mut(), 6.0);
    println!("440 Hz: {:.1} dB, 700 Hz: {:.1} dB, programs: {:?}", steady(&sound, 440.0), steady(&sound, 700.0), meccha_ears::running());
    assert!(steady(&sound, 440.0) > -30.0 && steady(&sound, 700.0) < -80.0);
}

/// Two at once: only the one that was asked for is heard, by its name and by
/// its process, also when it starts after the listening did.
#[test]
fn one_program_is_heard_without_the_other() {
    if !wanted() {
        return;
    }
    let (low, high) = (tone(500.0, 25.0), tone(1300.0, 25.0));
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
        let sound = hear(ears.as_mut(), 5.0);
        println!("by name: 500 Hz {:.1} dB, the other's 1300 Hz {:.1} dB", steady(&sound, 500.0), steady(&sound, 1300.0));
        assert!(steady(&sound, 500.0) > -30.0 && steady(&sound, 1300.0) < -80.0);
        assert_eq!(ears.open(), Some(true));
    }
    std::thread::sleep(Duration::from_secs(if named { 0 } else { 4 }));
    let mut ears = meccha_ears::open(&Target::Own { name: "it".into(), pid: one.pid() }).unwrap();
    let mut all = meccha_ears::open(&Target::Everything).unwrap();
    let sound = hear(ears.as_mut(), 3.0);
    println!("by process: 500 Hz {:.1} dB, the other's 1300 Hz {:.1} dB", steady(&sound, 500.0), steady(&sound, 1300.0));
    assert!(steady(&sound, 500.0) > -30.0 && steady(&sound, 1300.0) < -80.0);
    let both = hear(all.as_mut(), 2.0);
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
    println!("open after {} ms", asked.elapsed().as_millis());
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
    let scribes = voice.clone();
    let kept = std::env::temp_dir().join("meccha-ears-kept.wav");
    let options = Options { words: true, keep: Some(kept.clone()), scratch: std::env::temp_dir() };
    let one = play(&later(&file, 3), "EarsAlpha");
    let asked = Instant::now();
    let ears = Listening::start(Target::Own { name: "it".into(), pid: one.pid() }, options, Box::new(move || scribes.scribe(None))).unwrap();
    println!("open after {} ms", asked.elapsed().as_millis());
    let last: String = text.split_whitespace().rev().take(2).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" ");
    ears.eager(true);
    let began = Instant::now();
    while !ears.said(&last) && began.elapsed() < Duration::from_secs(90) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let waited = ears.quiet_for();
    ears.eager(false);
    let heard = ears.heard(Duration::from_secs(60), &AtomicBool::new(false));
    println!("waited for {last:?}: known {waited:?} s after the sound ended, {:.1} s after it began\n{}", began.elapsed().as_secs_f64(), say::told(&heard, "it"));
    let all: String = heard.lines.iter().map(|l| l.text.as_str()).chain([heard.unfinished.as_str()]).collect::<Vec<_>>().join(" ");
    let share = wrong(&text, &all);
    println!("words wrong: {:.0}% of {}", share * 100.0, text.split_whitespace().count());
    assert!(share <= 0.15, "{all}");
    assert!(matches!(heard.written, Written::Upto(_)));
    assert!(heard.lines.windows(2).all(|w| w[0].at < w[1].at) && heard.lines.len() > 1);
    ears.close();
    assert!(!ears.is_on());
    // What was kept is the same sound.
    let again = meccha_watch::watch(&kept, &Default::default()).unwrap();
    assert!(again.text.starts_with("Sound: "), "{}", again.text);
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
