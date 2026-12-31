//! `meccha voice`: one dictation without the interactive UI, and the voice
//! state for the desktop client. The engine is the same (`crate::voice`);
//! this module only prints its events as lines or JSON and stops on a line
//! from stdin. A live session (`crate::live::dictation`) tells the same events.

use std::io::Write as _;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::AsyncBufReadExt as _;

use crate::cli::VoiceArgs;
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

async fn download(engine: &crate::voice::Voice, args: &VoiceArgs) -> i32 {
    let mut dl = engine.download();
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
                crate::dictate::downloaded();
                if args.enable {
                    let _ = crate::dictate::save("on", json!(true));
                }
                if args.json {
                    emit(json!({ "type": "done" }));
                } else {
                    say("Voice is ready.");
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
        blocks: Vec<crate::voice::aloud::Block>,
        #[serde(default)]
        language: Option<String>,
        #[serde(default)]
        chosen: bool,
    }
    match serde_json::from_str::<Read>(line) {
        Ok(Read { id, blocks, language, chosen }) => {
            json!({ "type": "sentences", "id": id, "sentences": crate::voice::aloud::sentences(&blocks, language.as_deref(), chosen) })
        }
        Err(error) => json!({ "type": "error", "message": format!("This is no text to read aloud ({error})"), "fix": "" }),
    }
}

/// Answers until stdin closes: whoever reads much aloud starts this once.
async fn aloud() -> i32 {
    let mut lines = tokio::io::BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if !line.trim().is_empty() {
            emit(sentences(&line));
        }
    }
    0
}

pub async fn run(args: VoiceArgs) -> anyhow::Result<i32> {
    if args.aloud {
        return Ok(aloud().await);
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
        return Ok(download(&engine, &args).await);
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
