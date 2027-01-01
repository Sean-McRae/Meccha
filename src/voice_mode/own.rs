//! What Meccha itself said aloud, and when: who listens to the room or to
//! the loudspeaker holds it against what it hears.

use super::lock;
use crate::voice::talk::hears;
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
    /// The whole sentence, and how much of it had been said before: it goes
    /// on where it was held.
    whole: String,
    skips: usize,
}

/// Letters in a second of speech, for a sentence that is not over; and the
/// times are only about right.
const LETTERS: f32 = 14.0;
const ABOUT: Duration = Duration::from_millis(500);

static SAID: Mutex<Vec<Own>> = Mutex::new(Vec::new());

/// `skips`: so much of it was heard before.
pub(super) fn begins(text: &str, skips: usize) {
    let mut said = lock(&SAID);
    let now = Instant::now();
    said.retain(|own| own.to.is_none_or(|to| now.duration_since(to) < KEPT));
    said.push(Own { from: now, to: None, text: text.get(skips..).unwrap_or(text).to_string(), whole: text.to_string(), skips });
}

/// The one that sounds is over. `heard`: how much of it had sounded.
pub(super) fn ends(heard: Option<f32>) {
    let mut said = lock(&SAID);
    let Some(own) = said.iter_mut().rev().find(|own| own.to.is_none()) else { return };
    own.to = Some(Instant::now());
    if let Some(heard) = heard {
        own.text = hears::up_to(&own.whole, heard).get(own.skips..).unwrap_or("").to_string();
    }
}

/// What sounded at any time since then, oldest first.
pub(crate) fn own_words(since: Instant) -> Vec<Own> {
    lock(&SAID).iter().filter(|own| own.to.is_none_or(|to| to >= since)).cloned().collect()
}

/// The same as one text, without what was over by then: the person may say
/// words that stood in the sentence before.
pub(super) fn text(since: Instant) -> String {
    let rest = |own: Own| {
        let past = since.saturating_duration_since(own.from).saturating_sub(ABOUT).as_secs_f32();
        let whole = own.to.map_or(own.text.chars().count() as f32 / LETTERS, |to| to.duration_since(own.from).as_secs_f32());
        let over = if past > 0.0 { hears::up_to(&own.text, past / whole.max(0.1)).len() } else { 0 };
        own.text[over..].trim_start().to_string()
    };
    own_words(since).into_iter().map(rest).collect::<Vec<_>>().join(" ")
}
