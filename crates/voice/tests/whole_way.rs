//! Speech the whole way: a program plays a recorded text into a made-up sound
//! card, Meccha records its microphone as it records a person's, and the words
//! have to come out.
//!
//! Only where `MECCHA_VOICE_TEST` holds a part of the name of that made-up
//! microphone (`.github/workflows/ears.yml`). Any other is never opened: not
//! on a machine where somebody could be in the room.

use meccha_voice::{DownloadEvent, Event, Listen, Microphone, Readiness, State, Voice};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Player(Child);

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn play(file: &str) -> Player {
    let mut c = if cfg!(windows) {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-Command", &format!("(New-Object Media.SoundPlayer '{file}').PlaySync()")]);
        c
    } else {
        let mut c = Command::new("paplay");
        c.arg(file);
        c
    };
    Player(c.stdin(Stdio::null()).stdout(Stdio::null()).spawn().expect("the player starts"))
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// The share of the words that are wrong, missing or too many.
fn wrong(said: &str, heard: &str) -> f64 {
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

#[tokio::test(flavor = "multi_thread")]
async fn a_spoken_text_comes_out_as_words() {
    let Ok(wanted) = std::env::var("MECCHA_VOICE_TEST") else { return println!("not run: MECCHA_VOICE_TEST is not set") };
    assert!(!wanted.trim().is_empty(), "MECCHA_VOICE_TEST has to name the made-up microphone");
    let (file, text) = (std::env::var("MECCHA_EARS_SPEECH").unwrap(), std::env::var("MECCHA_EARS_TEXT").unwrap());
    let voice = Voice::new();
    if voice.readiness() != Readiness::Ready {
        let (mut download, mut last) = (voice.download(), None);
        while let Some(event) = download.next().await {
            last = Some(event);
        }
        assert_eq!(last, Some(DownloadEvent::Done));
    }
    let found = voice.microphones().await.unwrap();
    println!("microphones: {found:?}");
    let ours = |m: &&Microphone| m.name.contains(&wanted) || m.id.contains(&wanted);
    let ours = found.iter().find(ours).expect("the made-up microphone is there");
    // As a person has it: the default, where it is the made-up one.
    let microphone = (!ours.is_default).then(|| ours.id.clone());
    println!("recording {}, {}", ours.name, if microphone.is_none() { "the default" } else { "by its name" });
    voice.warm_up();
    let asked = Instant::now();
    let mut session = voice.start(Listen { microphone, ..Default::default() });
    let (mut player, mut spoke, mut first, mut live, mut stopped) = (None, None, None, Vec::new(), None);
    let last = loop {
        let event = tokio::time::timeout(Duration::from_secs(120), session.next()).await.expect("something is heard of voice").expect("a last event");
        match event {
            Event::State(State::Listening) if player.is_none() => {
                println!("the microphone is open after {} ms", asked.elapsed().as_millis());
                player = Some(play(&file));
            }
            Event::State(State::Speech) => _ = spoke.get_or_insert_with(Instant::now),
            Event::Text(now) => {
                let since = spoke.map(|s: Instant| s.elapsed().as_millis());
                if !now.text().trim().is_empty() && first.is_none() {
                    first = since;
                }
                live.push((since, now.text()));
                // The last word stands there: the person ends it.
                let (heard, said) = (words(&now.text()), words(&text));
                if stopped.is_none() && heard.last() == said.last() && heard.len() * 10 >= said.len() * 8 {
                    stopped = Some(Instant::now());
                    session.stop();
                }
            }
            Event::Notice(notice) => println!("notice: {notice:?}"),
            Event::Final(done) => break done,
            Event::Cancelled | Event::Failed(_) | Event::SoFar(_) | Event::Said(..) | Event::CutsIn(_) | Event::Deaf(_) => panic!("{event:?}"),
            Event::State(_) => {}
        }
        // Not every last word is told while it is spoken.
        let over = player.as_mut().is_some_and(|p| p.0.try_wait().unwrap().is_some());
        if over && stopped.is_none() {
            stopped = Some(Instant::now());
            session.stop();
        }
    };
    for (at, now) in &live {
        println!("{at:?} ms: {now}");
    }
    let share = wrong(&text, &last.text);
    println!("first words after {first:?} ms of speech, the whole text {} ms after the end, {:.0}% of {} words wrong, {:.1} s recorded\n{}", stopped.map_or(0, |s| s.elapsed().as_millis()), share * 100.0, words(&text).len(), last.recorded.as_secs_f64(), last.text);
    assert!(first.is_some(), "words are shown while the person speaks");
    assert!(share <= 0.15, "{}", last.text);
}
