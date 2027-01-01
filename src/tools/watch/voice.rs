//! What watching along says to the person. It stands in the chat in any case;
//! where voice mode is on, it is spoken as well.

use crate::voice::talk::hears::{heard, Heard};
use crate::voice_mode;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Something to say about what is there now.
pub(super) struct Remark {
    pub text: String,
    /// A newer one about the same takes the place of one that waits.
    pub about: String,
    /// They asked for it.
    pub answers: bool,
    pub until: Instant,
    /// Whether what it is about is still there.
    pub still: Box<dyn Fn() -> bool + Send>,
}

/// Whether remarks nobody asked for one by one are welcome now.
pub(super) fn wants() -> bool {
    !voice_mode::on() || voice_mode::wants_remarks()
}

/// Whether some of these words of the person's came by voice: a loudspeaker
/// or somebody else in the room may have said them.
pub(super) fn by_voice(message: &str) -> bool {
    voice_mode::by_voice(message)
}

/// What of these words from the loudspeaker Meccha did not say itself.
pub(super) fn not_own(line: String) -> Option<String> {
    let now = Instant::now();
    let own = voice_mode::own_words(now.checked_sub(Duration::from_secs(12)).unwrap_or(now));
    if own.is_empty() {
        return Some(line);
    }
    let own: Vec<String> = own.into_iter().map(|own| own.text).collect();
    match heard(&line, &own.join(" "), false) {
        Heard::Nothing => None,
        Heard::Words(words) => Some(words),
        _ => Some(line),
    }
}

/// Whoever calls this knows that it still fits; where it is spoken, it is
/// asked again when its turn comes.
pub(super) fn say(remark: Remark) {
    let Remark { text, about, answers, until, still } = remark;
    chat(text.clone());
    if voice_mode::on() {
        // Whether it was heard changes nothing here: the chat has it.
        drop(voice_mode::remark(voice_mode::Remark { text, about, answers, until, still }));
    }
}

/// Lines that wait until the terminal can show one.
static WAIT: Mutex<Vec<(Instant, String)>> = Mutex::new(Vec::new());

/// A line to the person in the chat. In a terminal that is at work just then
/// it comes as soon as there is room for it.
pub(in crate::tools) fn chat(text: String) {
    if cfg!(test) {
        SAID.lock().unwrap_or_else(|p| p.into_inner()).push(text);
        return;
    }
    if crate::live::on() {
        return crate::live::notice(&text);
    }
    let mut wait = WAIT.lock().unwrap_or_else(|p| p.into_inner());
    wait.push((Instant::now(), text));
    if wait.len() > 1 {
        return;
    }
    drop(wait);
    let _ = std::thread::Builder::new().name("watching-says".into()).spawn(|| loop {
        let Some((at, text)) = WAIT.lock().unwrap_or_else(|p| p.into_inner()).first().cloned() else { return };
        if crate::composer::say(&format!("  {text}")) || at.elapsed() > Duration::from_secs(600) {
            let mut wait = WAIT.lock().unwrap_or_else(|p| p.into_inner());
            wait.remove(0);
            if wait.is_empty() {
                return;
            }
        } else {
            std::thread::sleep(Duration::from_millis(100));
        }
    });
}

/// What tests read of it.
pub(super) static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
