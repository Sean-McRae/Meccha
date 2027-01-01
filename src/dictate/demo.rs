//! `MECCHA_VOICE_SCRIPT` with stage directions, for trying the interface by
//! hand in a debug build: a dictation with mishearings, doubts, pauses and
//! every microphone problem. Released builds ignore the variable.
//!
//! ```text
//! MECCHA_VOICE_SCRIPT="Fix the ~parser [pause:3] and wreck>rerun the tests."
//! ```
//!
//! `~word` is a word the engine is unsure of; `heard>meant` is shown as
//! `heard` until it settles. Directions: `[pause:SECONDS]`, `[muted]`,
//! `[halt]` (a silence that may be the end) and `[said]` (the end of one thing said) and `[over]` (what
//! follows is said over Meccha's own voice), all in voice mode, `[quiet]`, `[clipping]`, `[ok]` (the notice is over), `[unplugged]`,
//! `[none]` (no microphone), `[download:MB]`, `[download-fails]`,
//! `[opening:SECONDS]`, `[finishing:SECONDS]`.

use crate::voice::Voice;

#[cfg(not(debug_assertions))]
pub(super) fn from_env() -> Option<Voice> {
    None
}

#[cfg(not(debug_assertions))]
pub(super) fn downloaded() -> Option<Voice> {
    None
}

#[cfg(debug_assertions)]
pub(super) fn from_env() -> Option<Voice> {
    Some(Voice::scripted(script(&std::env::var("MECCHA_VOICE_SCRIPT").ok()?)))
}

/// The same script once its pretend download is done.
#[cfg(debug_assertions)]
pub(super) fn downloaded() -> Option<Voice> {
    let mut script = script(&std::env::var("MECCHA_VOICE_SCRIPT").ok()?);
    script.readiness = crate::voice::Readiness::Ready;
    Some(Voice::scripted(script))
}

#[cfg(any(debug_assertions, test))]
pub(super) fn script(text: &str) -> crate::voice::script::Script {
    use crate::voice::script::{Script, Step};
    use crate::voice::{Beside, ErrorKind, LiveText, Notice, NoticeKind, Transcript, VoiceError, Word};
    use std::time::Duration;

    let mut script = Script::saying("");
    let mut steps = vec![Step::Pause(Duration::from_millis(400))];
    let mut words: Vec<(String, String, f32)> = Vec::new();
    let live = |words: &[(String, String, f32)], settled: usize| {
        let join = |part: &[(String, String, f32)], meant: bool| {
            part.iter().map(|w| if meant { w.1.as_str() } else { w.0.as_str() }).collect::<Vec<_>>().join(" ")
        };
        let mut text = LiveText { settled: join(&words[..settled], true), changing: join(&words[settled..], false) };
        if !text.settled.is_empty() && !text.changing.is_empty() {
            text.changing.insert(0, ' ');
        }
        text
    };
    let notice = |kind, message: &str| Step::Notice(Some(Notice { kind, message: message.into() }));
    let mut settled = 0;
    for token in text.split_whitespace() {
        if let Some(direction) = token.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            let (name, value) = direction.split_once(':').unwrap_or((direction, ""));
            let number: f64 = value.parse().unwrap_or(1.0);
            let time = Duration::from_secs_f64(number.max(0.0));
            match name {
                "pause" => {
                    settled = words.len();
                    steps.push(Step::Text(live(&words, settled)));
                    steps.push(Step::Pause(time));
                }
                "halt" => {
                    settled = words.len();
                    steps.push(Step::Text(live(&words, settled)));
                    steps.push(Step::SoFar);
                }
                "said" => {
                    let text = words.iter().map(|w| w.1.as_str()).collect::<Vec<_>>().join(" ");
                    steps.push(Step::Said(Transcript { text, ..Transcript::default() }));
                    words.clear();
                    settled = 0;
                }
                "over" => steps.push(Step::CutsIn),
                "muted" => steps.push(notice(NoticeKind::Silent, "Your microphone is muted · unmute it in the sound settings")),
                "quiet" => steps.push(notice(NoticeKind::TooQuiet, "You are hard to hear · move closer to the microphone")),
                "clipping" => steps.push(notice(NoticeKind::Clipping, "Too loud, the sound is cut off · move back or lower the input level")),
                "ok" => steps.push(Step::Notice(None)),
                "plays" => steps.push(Step::Plays(Beside::Sounds)),
                "silent" => steps.push(Step::Plays(Beside::Silent)),
                "unknown" => steps.push(Step::Plays(Beside::Unknown)),
                "unplugged" => {
                    steps.push(Step::Fail(VoiceError::new(ErrorKind::MicrophoneGone, "The microphone was unplugged", "Plug it in and start again")))
                }
                "none" => {
                    let error = VoiceError::new(ErrorKind::NoMicrophone, "No microphone was found", "Connect one and start again");
                    script.microphones = Err(error.clone());
                    steps.insert(0, Step::Fail(error));
                }
                "download" => script = script.needing_download((number * 1_000_000.0) as u64),
                "download-fails" => {
                    script.download_error = Some(VoiceError::new(ErrorKind::Download, "The connection to example.com was lost", "/voice goes on from here"));
                }
                "opening" => script.opening = time,
                "finishing" => script.finishing = time,
                _ => {}
            }
            continue;
        }
        let (token, sure) = token.strip_prefix('~').map(|t| (t, 0.2)).unwrap_or((token, 0.95));
        let (heard, meant) = token.split_once('>').unwrap_or((token, token));
        words.push((heard.to_string(), meant.to_string(), sure));
        steps.push(Step::Talk(Duration::from_millis(180 + 25 * meant.chars().count().min(12) as u64)));
        let ends = meant.ends_with(['.', '?', '!', '。']);
        settled = if ends { words.len() } else { settled.max(words.len().saturating_sub(3)) };
        steps.push(Step::Text(live(&words, settled)));
        if ends {
            steps.push(Step::Pause(Duration::from_millis(700)));
        }
    }
    script.steps = steps;
    if let Ok(end) = &mut script.end {
        end.words = words.iter().map(|(_, meant, sure)| Word { text: meant.clone(), confidence: Some(*sure) }).collect();
        end.text = words.iter().map(|(_, meant, _)| meant.as_str()).collect::<Vec<_>>().join(" ");
    }
    script
}
