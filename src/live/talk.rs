//! Voice mode in a live session: `talk` lines from the person's own program
//! switch it on and off (`crate::voice_mode`), and what happens is told as
//! `talk` lines. What the person says goes in as a message of theirs, so the
//! session goes on in writing or speaking at any moment.

use super::{asks, dictation, emit, waiting};
use crate::voice_mode::{self, Do, Hands, Port};
use serde_json::{json, Value};

struct Live {
    id: Option<String>,
}

fn say(id: &Option<String>, event: Value) {
    emit(json!({"type": "talk", "id": id, "event": event}));
}

impl Port for Live {
    fn tell(&self, event: Value) {
        say(&self.id, event);
    }

    fn send(&self, id: &str, text: &str) {
        waiting::message(Some(id.to_string()), text.to_string(), false);
    }

    fn interrupt(&self) {
        super::interrupt();
    }

    fn works(&self) -> bool {
        super::turn_open()
    }

    fn answer(&self, id: &str, line: Value) {
        asks::answer(id, &line);
    }
}

/// A `talk` line.
pub(super) fn heard(id: Option<String>, said: &Value) {
    let what = match said["do"].as_str() {
        Some("start") => {
            let hands = if said["hands"] == "key" { Hands::Key } else { Hands::Free };
            let taken = dictation::runs() || !voice_mode::start(id.clone(), hands, Box::new(Live { id: id.clone() }));
            if taken {
                say(&id, json!({"type": "error", "kind": "busy", "message": "Meccha is listening already", "fix": "Finish that first", "text": ""}));
            }
            return;
        }
        Some("stop") => Do::Stop,
        Some("mute") => Do::Mute,
        Some("unmute") => Do::Unmute,
        Some("hush") => Do::Hush,
        Some("press") => Do::Press,
        Some("release") => Do::Release,
        _ => return,
    };
    // Over already: who asks for the end is told so, and waits for nothing.
    if !voice_mode::order(id.as_deref(), what) && what == Do::Stop {
        say(&id, json!({"type": "ended"}));
    }
}
