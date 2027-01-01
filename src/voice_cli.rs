//! `meccha voice`: one dictation without the interactive UI, and the voice
//! state for the desktop client. The engine is the same (`crate::voice`);
//! this module only prints its events as lines or JSON and stops on a line
//! from stdin. A live session (`crate::live::dictation`) tells the same events.

use std::io::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::AsyncBufReadExt as _;

use crate::cli::VoiceArgs;
use crate::voice::aloud;
use crate::voice::settings::{self, SPEEDS, SYSTEM};
use crate::voice::talk::mouth::{self, Mouth as _};
use crate::voice::talk::natural;
use crate::voice::{DownloadEvent, ErrorKind, Event, Listen, LiveText, Readiness, State, VoiceError};

fn say(text: &str) {
    let _ = writeln!(std::io::stdout(), "{text}");
    let _ = std::io::stdout().flush();
}

fn emit(value: Value) {
    say(&value.to_string());
}

fn kind_name(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::NoSoundSystem => "no_sound_system",
        ErrorKind::NoMicrophone => "no_microphone",
        ErrorKind::PermissionDenied => "permission_denied",
        ErrorKind::MicrophoneGone => "microphone_gone",
        ErrorKind::ModelMissing => "model_missing",
        ErrorKind::ModelDamaged => "model_damaged",
        ErrorKind::Download => "download",
        ErrorKind::NoRoom => "no_room",
        ErrorKind::Server => "server",
        ErrorKind::Settings => "settings",
        ErrorKind::Internal => "internal",
    }
}

pub(crate) fn error_json(error: &VoiceError) -> Value {
    json!({
        "type": "error",
        "kind": kind_name(error.kind),
        "message": error.message,
        "fix": error.fix,
    })
}

fn offer_json(offer: &crate::voice::ModelOffer) -> Value {
    json!({
        "name": offer.name,
        "credit": offer.credit,
        "bytes": offer.bytes,
        "done": offer.done,
        "host": offer.host,
        "folder": offer.folder.display().to_string(),
    })
}

fn state_name(state: State) -> &'static str {
    match state {
        State::Preparing => "preparing",
        State::Listening => "listening",
        State::Speech => "speech",
        State::Finishing => "finishing",
    }
}

/// Why nothing can be dictated now, as the event that ends it.
pub(crate) fn not_ready(readiness: Readiness) -> Option<Value> {
    match readiness {
        Readiness::Ready => None,
        Readiness::NeedsModel(offer) => Some(json!({ "type": "needs_model", "offer": offer_json(&offer) })),
        Readiness::Unavailable(error) => Some(error_json(&error)),
    }
}

/// Tells what a dictation reports as JSON.
#[derive(Default)]
pub(crate) struct Teller {
    live: LiveText,
}

impl Teller {
    /// The event, and the exit code when it is the last one.
    pub(crate) fn tell(&mut self, event: Option<Event>) -> (Value, Option<i32>) {
        let failed = |error: &VoiceError, text: &str, live: &LiveText| {
            let mut value = error_json(error);
            // Nothing that was heard is lost.
            let shown = live.text();
            value["text"] = json!(if text.trim().is_empty() { shown.trim() } else { text.trim() });
            (value, Some(1))
        };
        match event {
            Some(Event::State(state)) => (json!({ "type": "state", "state": state_name(state) }), None),
            Some(Event::Text(live)) => {
                let value = json!({ "type": "text", "settled": live.settled, "changing": live.changing, "text": live.text() });
                self.live = live;
                (value, None)
            }
            Some(Event::Notice(notice)) => {
                (json!({ "type": "notice", "kind": notice.as_ref().map(|n| format!("{:?}", n.kind)), "message": notice.as_ref().map(|n| n.message.clone()) }), None)
            }
            Some(Event::SoFar(text)) => (json!({ "type": "halt", "text": text }), None),
            Some(Event::CutsIn(_)) => (json!({ "type": "cuts_in" }), None),
            Some(Event::Deaf(why)) => (json!({ "type": "deaf", "deaf": why.is_some() }), None),
            Some(Event::Said(transcript, _)) => {
                self.live = LiveText::default();
                (json!({ "type": "said", "text": transcript.text }), None)
            }
            Some(Event::Final(transcript)) => {
                let text = transcript.text.trim();
                let doubts = crate::dictate::doubts(text, &transcript.words);
                // The last pass found nothing where words were shown: those stay.
                let kept = self.live.text();
                let text = if text.is_empty() { kept.trim() } else { text };
                let value = json!({ "type": "final", "text": text, "words": text.split_whitespace().count(), "doubts": doubts, "recorded": transcript.recorded.as_secs_f64() });
                (value, Some(0))
            }
            Some(Event::Cancelled) => (json!({ "type": "cancelled", "text": self.live.text().trim() }), Some(130)),
            Some(Event::Failed(failure)) => failed(&failure.error, &failure.text, &self.live),
            None => failed(&VoiceError::new(ErrorKind::Internal, "Voice stopped unexpectedly", "Start it again"), "", &self.live),
        }
    }
}

/// Who speaks, who else there is, and what it takes to have them.
pub(crate) fn speaks() -> Value {
    let set = settings::Settings::load().unwrap_or_default();
    let voices: Vec<Value> = natural::VOICES.iter().map(|v| json!({ "name": v.name, "accent": v.accent, "woman": v.woman })).collect();
    json!({
        "voice": mouth::speaker(&set).map_or(SYSTEM, |v| v.name),
        "speed": exactly(set.speed.unwrap_or(1.0)),
        "language": natural::LANGUAGE,
        "downloaded": natural::installed(),
        "asked": crate::dictate::settings().asked_voice,
        "offer": offer_json(&natural::offer()),
        "voices": voices,
    })
}

async fn status(engine: &crate::voice::Voice, json_mode: bool) -> i32 {
    let settings = crate::dictate::settings();
    let microphones = engine.microphones().await.unwrap_or_default();
    let microphones_json = json!(microphones
        .iter()
        .map(|mic| json!({ "id": mic.id, "name": mic.name, "default": mic.is_default, "muted": mic.muted }))
        .collect::<Vec<_>>());
    let with_settings = |mut value: Value| {
        value["microphone"] = json!(settings.microphone);
        value["language"] = json!(settings.language);
        value["microphones"] = microphones_json.clone();
        value["speaks"] = speaks();
        value
    };
    let on = settings.on;
    match engine.readiness() {
        Readiness::Ready => {
            if json_mode {
                emit(with_settings(json!({ "ready": true, "state": "ready", "on": on })));
            } else {
                say("Voice is ready.");
            }
            0
        }
        Readiness::NeedsModel(offer) => {
            if json_mode {
                emit(with_settings(json!({ "ready": false, "state": "needs_model", "on": on, "offer": offer_json(&offer) })));
            } else {
                say(&format!("Voice needs {} ({:.0} MB), from {}.", offer.name, offer.bytes as f64 / 1e6, offer.host));
            }
            0
        }
        Readiness::Unavailable(error) => {
            if json_mode {
                emit(with_settings(json!({ "ready": false, "state": "unavailable", "on": on, "error": error_json(&error) })));
            } else {
                eprintln!("{error}");
            }
            1
        }
    }
}

async fn set_microphone(engine: &crate::voice::Voice, wanted: &str, json_mode: bool) -> i32 {
    let wanted = wanted.trim();
    let clear = wanted.is_empty() || wanted.eq_ignore_ascii_case("default") || wanted.eq_ignore_ascii_case("system");
    let value = if clear {
        serde_json::Value::Null
    } else {
        let found = match engine.microphones().await {
            Ok(found) => found,
            Err(error) => {
                if json_mode {
                    emit(error_json(&error));
                } else {
                    eprintln!("{error}");
                }
                return 1;
            }
        };
        let Some(mic) = found.iter().find(|mic| mic.id == wanted) else {
            let names = found.iter().map(|mic| format!("{} ({})", mic.name, mic.id)).collect::<Vec<_>>().join(", ");
            let fix = if names.is_empty() { "Connect a microphone and try again".to_string() } else { format!("Choose one of: {names}") };
            let error = VoiceError::new(ErrorKind::MicrophoneGone, format!("The microphone {wanted} is not connected"), fix);
            if json_mode {
                emit(error_json(&error));
            } else {
                eprintln!("{error}");
            }
            return 1;
        };
        json!(mic.id)
    };
    match crate::dictate::save("microphone", value) {
        Ok(()) => {
            if json_mode {
                emit(json!({ "ok": true }));
            } else {
                say("Microphone saved.");
            }
            0
        }
        Err(error) => {
            let error = VoiceError::new(ErrorKind::Internal, format!("The microphone setting could not be saved ({error})"), "Try again");
            if json_mode {
                emit(error_json(&error));
            } else {
                eprintln!("{error}");
            }
            1
        }
    }
}

/// Saves one setting of the voice that speaks.
fn set(what: &str, key: &str, value: Value, json_mode: bool) -> i32 {
    match crate::dictate::save(key, value) {
        Ok(()) if json_mode => emit(json!({ "ok": true })),
        Ok(()) => say(&format!("{what} saved.")),
        Err(error) => return failed(&VoiceError::new(ErrorKind::Internal, format!("The setting could not be saved ({error})"), "Try again"), json_mode),
    }
    0
}

fn failed(error: &VoiceError, json_mode: bool) -> i32 {
    if json_mode {
        emit(error_json(error));
    } else {
        eprintln!("{error}");
    }
    1
}

fn set_voice(name: &str, json_mode: bool) -> i32 {
    match natural::speaker(name).map(|v| v.name).or(name.trim().eq_ignore_ascii_case(SYSTEM).then_some(SYSTEM)) {
        Some(name) => {
            // Who chose a voice need not be asked any more whether they want one.
            let _ = crate::dictate::save("asked_voice", json!(true));
            set("Voice", "speaks_as", json!(name), json_mode)
        }
        None => {
            let names = natural::VOICES.iter().map(|v| v.name).collect::<Vec<_>>().join(", ");
            failed(&VoiceError::new(ErrorKind::Settings, format!("There is no voice {}", name.trim()), format!("Choose {SYSTEM} or one of: {names}")), json_mode)
        }
    }
}

/// As it was written: 1.2, not 1.2000000476837158.
fn exactly(number: f32) -> f64 {
    number.to_string().parse().unwrap_or(1.0)
}

fn set_speed(speed: f32, json_mode: bool) -> i32 {
    if SPEEDS.contains(&speed) {
        return set("Speed", "speed", json!(exactly(speed)), json_mode);
    }
    failed(&VoiceError::new(ErrorKind::Settings, format!("{speed} is no speed it can speak at"), format!("Choose one from {} to {}", SPEEDS.start(), SPEEDS.end())), json_mode)
}

/// Says a text, aloud or into a file.
fn speak(text: &str, args: &VoiceArgs) -> i32 {
    // What goes into a file is for others, at the voice's own speed.
    let mut voice = if args.out.is_some() { mouth::unhurried() } else { mouth::chosen() };
    let mut when: Vec<Value> = Vec::new();
    let mut out: Option<(u32, Box<dyn crate::voice::play::Speaker>)> = None;
    let (mut rate, mut all, mut wrong) = (0, Vec::new(), None);
    for sentence in aloud::sentences(&aloud::markdown::blocks(text), args.language.as_deref(), false) {
        let before = all.len();
        let said = voice.say(&sentence.say, sentence.language, &mut |of: u32, sound: &[f32]| {
            if args.out.is_some() {
                // One file has one rate: that of its first sentence.
                let sound = if rate == 0 || rate == of { sound.to_vec() } else { crate::voice::sound::Resampler::between(of, rate).push(sound) };
                rate = if rate == 0 { of } else { rate };
                all.extend(sound);
                return true;
            }
            if out.as_ref().is_none_or(|(open, _)| *open != of) {
                match crate::voice::play::own(of) {
                    Ok(speaker) => out = Some((of, speaker)),
                    Err(error) => (out, wrong) = (None, Some(error)),
                }
            }
            let Some((_, speaker)) = &mut out else { return false };
            wrong = sound.chunks((of / 50).max(1) as usize).find_map(|part| speaker.play(part).err());
            wrong.is_none()
        });
        if let Some(error) = said.err().or(wrong.take()) {
            return failed(&error, args.json);
        }
        let at = |samples: usize| (samples as f64 / f64::from(rate.max(1)) * 100.0).round() / 100.0;
        when.push(json!({ "say": sentence.say, "from": at(before), "to": at(all.len()), "who": voice.who() }));
    }
    if let Some(file) = &args.out {
        if let Err(error) = std::fs::write(file, mouth::as_wave(rate, &all)) {
            return failed(&VoiceError::new(ErrorKind::Internal, format!("{} could not be written ({error})", file.display()), "Choose another place"), args.json);
        }
    } else if out.is_some() {
        // Its last moment still sounds.
        std::thread::sleep(Duration::from_millis(u64::from(crate::voice::play::AHEAD)));
    }
    if args.json {
        let mut told = json!({ "ok": true, "who": voice.who() });
        if args.out.is_some() {
            told["seconds"] = when.last().map_or(json!(0.0), |last| last["to"].clone());
            told["sentences"] = json!(when);
        }
        emit(told);
    } else {
        say(&format!("Spoken by {}.", voice.who()));
    }
    0
}

async fn download(mut dl: crate::voice::Download, args: &VoiceArgs) -> i32 {
    let mut failed = None;
    while let Some(event) = dl.next().await {
        match event {
            DownloadEvent::Progress { done, total } => {
                if args.json {
                    emit(json!({ "type": "progress", "done": done, "total": total }));
                }
            }
            DownloadEvent::Checking => {
                if args.json {
                    emit(json!({ "type": "checking" }));
                }
            }
            DownloadEvent::Done => {
                if args.download {
                    crate::dictate::downloaded();
                }
                if args.enable {
                    let _ = crate::dictate::save("on", json!(true));
                }
                if args.json {
                    emit(json!({ "type": "done" }));
                } else {
                    say(if args.download { "Voice is ready." } else { "Meccha's voice is ready." });
                }
                return 0;
            }
            DownloadEvent::Failed(error) => {
                failed = Some(error);
                break;
            }
        }
    }
    let error = failed.unwrap_or_else(|| VoiceError::new(ErrorKind::Download, "The download stopped", "Try again"));
    if args.json {
        emit(error_json(&error));
    } else {
        eprintln!("{error}");
    }
    1
}

async fn dictate(engine: &crate::voice::Voice, args: &VoiceArgs) -> i32 {
    if let Some(why) = not_ready(engine.readiness()) {
        let model = why["type"] == "needs_model";
        if args.json {
            emit(why);
        } else if model {
            eprintln!("Voice needs its speech model · run `meccha voice --download`");
        } else {
            eprintln!("{} · {}", why["message"].as_str().unwrap_or(""), why["fix"].as_str().unwrap_or(""));
        }
        return if model { 3 } else { 1 };
    }
    if args.enable {
        let _ = crate::dictate::save("on", json!(true));
    }
    let silence = if args.silence > 0.0 { Some(Duration::from_secs_f64(args.silence)) } else { None };
    let settings = crate::dictate::settings();
    let mut session = engine.start(Listen {
        microphone: args.microphone.clone().or(settings.microphone),
        language: args.language.clone().or(settings.language),
        vocabulary: Vec::new(),
        stop_after_silence: silence,
        goes_on: None,
        played: None,
        own: None,
        room: None,
    });
    let mut lines = tokio::io::BufReader::new(tokio::io::stdin()).lines();
    let mut stdin_open = true;
    let mut ctrl_c = Box::pin(tokio::signal::ctrl_c());
    let mut cancelled = false;
    let mut teller = Teller::default();
    loop {
        tokio::select! {
            event = session.next() => {
                let (value, code) = teller.tell(event);
                let text = |key: &str| value[key].as_str().unwrap_or("");
                match text("type") {
                    _ if args.json => say(&value.to_string()),
                    "final" => say(text("text")),
                    "error" => eprintln!("{} · {}", text("message"), text("fix")),
                    _ => {}
                }
                if let Some(code) = code {
                    return code;
                }
            }
            line = lines.next_line(), if stdin_open => match line {
                Ok(Some(text)) => {
                    if text.trim() == "cancel" {
                        session.cancel();
                    } else {
                        session.stop();
                    }
                }
                Ok(None) | Err(_) => stdin_open = false,
            },
            _ = &mut ctrl_c, if !cancelled => {
                cancelled = true;
                session.cancel();
            },
        }
    }
}

/// `{"type":"read","id":…,"blocks":[…],"language":"de","chosen":true}`: a text
/// as it is shown. Answered by its sentences, each with the words a voice says
/// for it and the part of the block that is marked meanwhile.
fn sentences(line: &str) -> Value {
    #[derive(serde::Deserialize)]
    struct Read {
        #[serde(default)]
        id: Value,
        blocks: Vec<aloud::Block>,
        #[serde(default)]
        language: Option<String>,
        #[serde(default)]
        chosen: bool,
    }
    match serde_json::from_str::<Read>(line) {
        Ok(Read { id, blocks, language, chosen }) => {
            let set = settings::Settings::load().unwrap_or_default();
            // For these the voice is Meccha's: it is asked for with "say".
            let own = mouth::is_natural(&set, natural::LANGUAGE).then_some(natural::LANGUAGE);
            if let Some(speaker) = mouth::speaker(&set).filter(|_| own.is_some()) {
                // The first sentence does not wait for the voice to load.
                std::thread::spawn(move || natural::warm_up(speaker));
            }
            json!({ "type": "sentences", "id": id, "sentences": aloud::sentences(&blocks, language.as_deref(), chosen), "own": own })
        }
        Err(error) => json!({ "type": "error", "message": format!("This is no text to read aloud ({error})"), "fix": "" }),
    }
}

/// `{"type":"say","id":…,"text":"…","language":"en"}`: one sentence as sound,
/// with `voice` and `speed` where it is not to be as in the settings. Answered
/// by `sound` (`rate`, `samples`: 16 bits each, in Base64), piece by piece as
/// it is made, and at the end by `said` with `who`, or by `error`.
#[derive(serde::Deserialize)]
struct Say {
    #[serde(default)]
    id: Value,
    text: String,
    language: String,
    #[serde(default)]
    voice: Option<String>,
    #[serde(default)]
    speed: Option<f32>,
}

/// Says one after the other. What was asked for before the last `hush` is
/// not said any more, and what is being said ends.
fn say_all(asked: std::sync::mpsc::Receiver<(u64, Say)>, round: &AtomicU64) {
    use base64::Engine as _;
    let mut voice = mouth::Chosen::default();
    for (of, one) in asked {
        let wanted = || round.load(Ordering::SeqCst) == of;
        if !wanted() {
            continue;
        }
        (voice.voice, voice.speed) = (one.voice, one.speed);
        let said = voice.say(&one.text, &one.language, &mut |rate: u32, sound: &[f32]| {
            let bytes: Vec<u8> = sound.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
            if wanted() {
                emit(json!({ "type": "sound", "id": one.id, "rate": rate, "samples": base64::engine::general_purpose::STANDARD.encode(bytes) }));
            }
            wanted()
        });
        if !wanted() {
            continue;
        }
        match said {
            Ok(()) => emit(json!({ "type": "said", "id": one.id, "who": voice.who() })),
            Err(error) => {
                let mut error = error_json(&error);
                error["id"] = one.id;
                emit(error);
            }
        }
    }
}

/// Answers until stdin closes: whoever reads much aloud starts this once.
async fn read_aloud() -> i32 {
    let round = std::sync::Arc::new(AtomicU64::new(0));
    let (say, asked) = std::sync::mpsc::channel();
    let of = round.clone();
    std::thread::spawn(move || say_all(asked, &of));
    let mut lines = tokio::io::BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let line = line.trim();
        let what = serde_json::from_str::<Value>(line).unwrap_or_default();
        match what["type"].as_str() {
            Some("hush") => {
                round.fetch_add(1, Ordering::SeqCst);
            }
            Some("say") => match serde_json::from_value::<Say>(what) {
                Ok(one) => drop(say.send((round.load(Ordering::SeqCst), one))),
                Err(error) => emit(json!({ "type": "error", "message": format!("This is no sentence to say ({error})"), "fix": "" })),
            },
            _ if !line.is_empty() => emit(sentences(line)),
            _ => {}
        }
    }
    round.fetch_add(1, Ordering::SeqCst);
    0
}

pub async fn run(args: VoiceArgs) -> anyhow::Result<i32> {
    if args.aloud {
        return Ok(read_aloud().await);
    }
    crate::dictate::reload_settings();
    let engine = crate::dictate::engine();
    if args.status {
        return Ok(status(&engine, args.json).await);
    }
    if let Some(id) = &args.set_microphone {
        return Ok(set_microphone(&engine, id, args.json).await);
    }
    if args.download {
        return Ok(download(engine.download(), &args).await);
    }
    if args.download_voice {
        return Ok(download(natural::download(), &args).await);
    }
    if let Some(name) = &args.set_voice {
        return Ok(set_voice(name, args.json));
    }
    if let Some(speed) = args.set_speed {
        return Ok(set_speed(speed, args.json));
    }
    if let Some(text) = args.say.clone() {
        return Ok(tokio::task::spawn_blocking(move || speak(&text, &args)).await?);
    }
    Ok(dictate(&engine, &args).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_as_the_app_shows_it_comes_back_as_sentences() {
        let line = r#"{"type":"read","id":"r1","blocks":[{"kind":"heading","runs":[{"text":"Done"}]},{"kind":"text","runs":[{"text":"See "},{"text":"src/app.rs","code":true},{"text":" first. It is not long, and it has what you need."}]},{"kind":"code","code":"rs","runs":[{"text":"fn a() {}\nfn b() {}\n"}]},{"kind":"row","row":{"heads":["Name","Time"],"at":0,"of":1},"runs":[{"text":"Lamp"},{"text":"5","cell":1}]}]}"#;
        let answer = sentences(line);
        assert_eq!((&answer["type"], &answer["id"]), (&json!("sentences"), &json!("r1")));
        let said: Vec<&str> = answer["sentences"].as_array().unwrap().iter().map(|s| s["say"].as_str().unwrap()).collect();
        assert_eq!(said, ["Done.", "See app dot R S first.", "It is not long, and it has what you need.", "Rust code on the screen, 2 lines.", "Lamp, Time: 5."]);
        assert_eq!(answer["sentences"][1], json!({"block": 1, "from": 0, "to": 21, "say": "See app dot R S first.", "language": "en"}));
        assert_eq!(sentences("{}")["type"], "error");
    }
}
