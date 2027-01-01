//! Talking with somebody: a voice that speaks sentence by sentence and can
//! be cut in on ([`says`], [`mouth`]), when the person has finished
//! ([`turn`]), and whose words were heard ([`hears`]). The conversation
//! itself, with a session behind it, is the program's (`src/voice_mode`).

pub(crate) mod apart;
mod bends;
pub mod hears;
pub mod mouth;
pub mod natural;
pub mod own_voice;
mod pieces;
pub mod says;
pub mod tempo;
pub mod turn;

/// A text in the units its language is heard in: words, and signs where
/// nothing stands between them. Capitals and punctuation do not count.
fn units(text: &str) -> Vec<(usize, String)> {
    let apart = |c: char| matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}');
    let mut out: Vec<(usize, String)> = Vec::new();
    let mut open = false;
    for (at, c) in text.char_indices() {
        if !c.is_alphanumeric() {
            // "don't" is one word.
            open &= matches!(c, '\'' | '’');
            continue;
        }
        if !open || apart(c) {
            out.push((at, String::new()));
        }
        if let Some((_, unit)) = out.last_mut() {
            unit.extend(c.to_lowercase());
        }
        open = !apart(c);
    }
    out
}

/// Whether `text` is one of these phrases and nothing else.
fn is_one_of(text: &str, phrases: &str) -> bool {
    let plain = |text: &str| units(text).into_iter().map(|(_, unit)| unit).collect::<Vec<_>>().join(" ");
    let text = plain(text);
    !text.is_empty() && phrases.split('|').any(|phrase| plain(phrase) == text)
}
