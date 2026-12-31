//! What Meccha itself said aloud, and when: who listens to the room or to
//! the loudspeaker holds it against what it hears.

use super::lock;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Kept for so long, also after the mode has ended.
const KEPT: Duration = Duration::from_secs(600);

/// One sentence.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Own {
    pub from: Instant,
    /// `None` while it sounds.
    pub to: Option<Instant>,
    /// Where it was cut off, only as far as it was heard.
    pub text: String,
}

static SAID: Mutex<Vec<Own>> = Mutex::new(Vec::new());

pub(super) fn begins(text: &str) {
    let mut said = lock(&SAID);
    let now = Instant::now();
    said.retain(|own| own.to.is_none_or(|to| now.duration_since(to) < KEPT));
    said.push(Own { from: now, to: None, text: text.to_string() });
}

/// The one that sounds is over. `heard`: how much of it had sounded.
pub(super) fn ends(heard: Option<f32>) {
    let mut said = lock(&SAID);
    let Some(own) = said.iter_mut().rev().find(|own| own.to.is_none()) else { return };
    own.to = Some(Instant::now());
    if let Some(heard) = heard {
        own.text = crate::voice::talk::hears::up_to(&own.text, heard).to_string();
    }
}

/// What sounded at any time since then, oldest first.
pub(crate) fn own_words(since: Instant) -> Vec<Own> {
    lock(&SAID).iter().filter(|own| own.to.is_none_or(|to| to >= since)).cloned().collect()
}

/// The same as one text.
pub(super) fn text(since: Instant) -> String {
    own_words(since).into_iter().map(|own| own.text).collect::<Vec<_>>().join(" ")
}
