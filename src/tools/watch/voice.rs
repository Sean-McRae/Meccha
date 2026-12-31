//! What watching along says to the person. It stands in the chat in any case;
//! where voice mode is on, it is spoken as well.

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
    true
}

/// Whether some of these words of the person's came by voice: a loudspeaker
/// or somebody else in the room may have said them.
pub(super) fn by_voice(_message: &str) -> bool {
    false
}

pub(super) fn say(remark: Remark) {
    let Remark { text, about, answers, until, still } = remark;
    // Only a voice needs to know these.
    let _ = (about, answers);
    if Instant::now() < until && still() {
        chat(text);
    }
}

/// Lines that wait until the terminal can show one.
static WAIT: Mutex<Vec<(Instant, String)>> = Mutex::new(Vec::new());

/// A line to the person in the chat. In a terminal that is at work just then
/// it comes as soon as there is room for it.
pub(super) fn chat(text: String) {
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
