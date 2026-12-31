//! Speaking instead of typing: the microphone opens at a `dictate` line,
//! which only the person's own program can send, and closes at the next one,
//! with the session, or after a minute in which nobody speaks. The words are
//! told as they are heard and sent nowhere: they are for the message box.

use super::{closed, emit, lock};
use crate::dictate;
use crate::voice::{Event, State};
use crate::voice_cli::{not_ready, Teller};
use serde_json::{json, Value};
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::time::Instant;

/// How loud it is, told this often while the microphone is open.
const LEVELS: Duration = Duration::from_millis(50);

enum Told {
    Stop,
    Cancel,
}

struct Running {
    id: Option<String>,
    tell: UnboundedSender<Told>,
}

/// The one that runs: there is one microphone and one person.
static RUNNING: Mutex<Option<Running>> = Mutex::new(None);

fn say(id: &Option<String>, event: Value) {
    emit(json!({"type": "dictation", "id": id, "event": event}));
}

fn problem(message: &str, fix: &str) -> Value {
    json!({"type": "error", "kind": "busy", "message": message, "fix": fix, "text": ""})
}

/// A `dictate` line.
pub(super) fn heard(id: Option<String>, said: &Value) {
    let tell = |told: Told| {
        if let Some(running) = lock(&RUNNING).as_ref().filter(|running| id.is_none() || running.id == id) {
            let _ = running.tell.send(told);
        }
    };
    match said["do"].as_str() {
        Some("start") => {
            let (tell, told) = unbounded_channel();
            {
                let mut running = lock(&RUNNING);
                if running.is_some() || crate::voice_mode::on() {
                    return say(&id, problem("Meccha is listening already", "Finish that first"));
                }
                *running = Some(Running { id: id.clone(), tell });
            }
            tokio::spawn(run(id, told));
        }
        Some("stop") => tell(Told::Stop),
        Some("cancel") => tell(Told::Cancel),
        _ => {}
    }
}

/// Whether the microphone is taken.
pub(super) fn runs() -> bool {
    lock(&RUNNING).is_some()
}

/// Nobody listens any more: close the microphone.
pub(super) fn cancel() {
    if let Some(running) = lock(&RUNNING).as_ref() {
        let _ = running.tell.send(Told::Cancel);
    }
}

async fn run(id: Option<String>, told: UnboundedReceiver<Told>) {
    let last = listen(&id, told).await;
    // Free before the end is told, so that it may begin again at once.
    *lock(&RUNNING) = None;
    say(&id, last);
}

/// Until its last event, which is returned.
async fn listen(id: &Option<String>, mut told: UnboundedReceiver<Told>) -> Value {
    // The settings may have been changed in another window.
    dictate::reload_settings();
    let engine = dictate::engine();
    if let Some(event) = not_ready(engine.readiness()) {
        return event;
    }
    let mut settings = dictate::settings();
    if !settings.on && dictate::save("on", json!(true)).is_ok() {
        settings = dictate::settings();
    }
    dictate::note_use();
    if closed() {
        return json!({"type": "cancelled", "text": ""});
    }
    let mut session = engine.start(dictate::listen(&settings));
    let (mut teller, mut open, mut levels) = (Teller::default(), false, 0);
    let mut spoke = Instant::now();
    let mut frame = tokio::time::interval(LEVELS);
    frame.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            order = told.recv() => match order {
                Some(Told::Stop) => session.stop(),
                Some(Told::Cancel) | None => session.cancel(),
            },
            event = session.next() => {
                if let Some(Event::State(state)) = &event {
                    open = matches!(state, State::Listening | State::Speech);
                }
                if matches!(event, Some(Event::State(_) | Event::Text(_))) {
                    spoke = Instant::now();
                }
                let (mut value, end) = teller.tell(event);
                if end.is_some() {
                    if value["type"] == "final" {
                        // Never a word in doubt, and never a command: the
                        // program sees what else stands in its box.
                        let sure = value["doubts"].as_array().is_some_and(Vec::is_empty) && value["text"] != "";
                        value["send"] = json!(settings.send && sure);
                        if settings.send && sure {
                            crate::voice_mode::spoke(value["text"].as_str().unwrap_or(""));
                        }
                    }
                    return value;
                }
                say(id, value);
            }
            _ = frame.tick(), if open => {
                let count = session.level_count();
                if settings.animation && count > levels {
                    let new: Vec<f64> = session.levels(count - levels).iter().map(|level| (f64::from(level.height) * 100.0).round() / 100.0).collect();
                    say(id, json!({"type": "levels", "levels": new}));
                }
                levels = count;
                if spoke.elapsed() >= dictate::SILENCE {
                    open = false;
                    say(id, json!({"type": "notice", "kind": "Silence", "message": "Stopped listening after a minute of silence"}));
                    session.stop();
                }
            }
        }
    }
}

/// How far the speech model is, which `/voice` fetches when the person agreed.
pub(crate) fn downloading(done: u64, total: u64) {
    if super::on() {
        emit(json!({"type": "dictation", "id": null, "event": {"type": "progress", "done": done, "total": total}}));
    }
}
