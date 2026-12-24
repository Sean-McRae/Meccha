//! Names and terms the person may say, given in `Listen::vocabulary`, and
//! where in a transcript they may have been misheard.
//!
//! Nothing here changes text. It only proposes places where a term might
//! have been said; the speech model then compares both with the sound and
//! decides (`recognizer.rs`).

use std::collections::HashSet;

use super::Word;

/// More terms than this help little and cost time.
const MOST: usize = 1000;
/// The longest term, in spoken words.
const SPAN: usize = 4;

fn letters(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// A rough spelling of how a word sounds, in any Latin script: letters that
/// often stand for the same sound become one, and vowels count little.
fn sound(letters: &str) -> Vec<char> {
    let mut out: Vec<char> = Vec::new();
    let spelled = letters.replace("ph", "f").replace("qu", "kw").replace("ck", "k").replace("sh", "S").replace("ch", "S").replace('x', "ks");
    for c in spelled.chars() {
        let c = match c {
            'c' | 'q' | 'g' => 'k',
            'z' => 's',
            'v' | 'b' => 'p',
            'd' => 't',
            'y' | 'j' => 'i',
            'e' | 'o' | 'u' | 'ä' | 'ö' | 'ü' | 'é' | 'è' | 'á' | 'ó' => 'a',
            c => c,
        };
        if out.last() != Some(&c) {
            out.push(c);
        }
    }
    out
}

/// 1 for equal, 0 for nothing in common.
fn likeness(a: &[char], b: &[char]) -> f32 {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for x in a {
        let mut before = row[0];
        row[0] += 1;
        for (n, y) in b.iter().enumerate() {
            let change = before + usize::from(x != y);
            before = row[n + 1];
            row[n + 1] = change.min(row[n] + 1).min(row[n + 1] + 1);
        }
    }
    1.0 - row[b.len()] as f32 / a.len().max(b.len()).max(1) as f32
}

/// A term ready for comparing.
pub struct Term {
    pub text: String,
    letters: Vec<char>,
    sound: Vec<char>,
}

/// Terms as the person or the project wrote them, without repeats.
pub fn prepare(terms: impl IntoIterator<Item = String>) -> Vec<Term> {
    let mut seen = HashSet::new();
    let ready = terms.into_iter().filter_map(|text| {
        let text = text.trim().to_string();
        let flat = letters(&text);
        (flat.chars().count() >= 3 && seen.insert(text.clone())).then(|| Term { letters: flat.chars().collect(), sound: sound(&flat), text })
    });
    ready.take(MOST).collect()
}

/// A place where a term may have been misheard.
#[derive(Clone, Debug, PartialEq)]
pub struct Suspect {
    pub words: std::ops::Range<usize>,
    /// What to write there instead, with the space and punctuation around it.
    pub text: String,
    likeness: f32,
}

/// Whether every part of `text` is a single letter or digit.
fn spelled(text: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric()).all(|part| part.chars().count() <= 1)
}

/// The places worth hearing again, the likeliest first, none overlapping a
/// likelier one with the same term.
pub fn suspects(words: &[Word], terms: &[Term], most: usize) -> Vec<Suspect> {
    let mut found: Vec<Suspect> = Vec::new();
    let flat: Vec<String> = words.iter().map(|w| letters(&w.text)).collect();
    for start in 0..words.len() {
        for end in start + 1..=words.len().min(start + SPAN) {
            // Within one sentence.
            if words[start..end - 1].iter().any(|w| w.text.ends_with(['.', '?', '!', ',', ';', ':'])) {
                break;
            }
            let span = flat[start..end].concat();
            let span_letters: Vec<char> = span.chars().collect();
            if span_letters.len() < 2 {
                continue;
            }
            let span_sound = sound(&span);
            let text: String = words[start..end].iter().map(|w| w.text.as_str()).collect();
            let core = text.trim_matches(|c: char| !c.is_alphanumeric());
            // Spelled out letter by letter: that is what was said.
            if spelled(core) || words[start..end].iter().any(|w| spelled(&w.text) && letters(&w.text).chars().count() > 1) {
                continue;
            }
            for term in terms {
                if span_letters.len().abs_diff(term.letters.len()) > term.letters.len() / 2 + 1 {
                    continue;
                }
                // Already written, alone or next to other words.
                if core.split(' ').any(|word| word == term.text) || core == term.text {
                    continue;
                }
                let like = likeness(&span_letters, &term.letters).max(0.95 * likeness(&span_sound, &term.sound));
                if like < 0.45 {
                    continue;
                }
                let at = text.find(core).unwrap_or(0);
                let new = format!("{}{}{}", &text[..at], term.text, &text[at + core.len()..]);
                found.push(Suspect { words: start..end, text: new, likeness: like });
            }
        }
    }
    found.sort_by(|a, b| b.likeness.total_cmp(&a.likeness));
    let mut kept: Vec<Suspect> = Vec::new();
    for suspect in found {
        let again = |k: &Suspect| k.text.trim() == suspect.text.trim() && k.words.start < suspect.words.end && suspect.words.start < k.words.end;
        if kept.len() < most && !kept.iter().any(again) {
            kept.push(suspect);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<Word> {
        text.split_inclusive(' ').map(|w| Word { text: format!(" {}", w.trim()), confidence: Some(0.5) }).collect()
    }

    #[test]
    fn terms_that_sound_like_the_text_are_proposed_in_place() {
        let terms = prepare(["Kubernetes", "nginx", "Meccha", "serde_json"].map(String::from));
        let found = suspects(&words("we run mecha, on cooper netties today"), &terms, 8);
        assert!(found.windows(2).all(|pair| pair[0].likeness >= pair[1].likeness));
        let texts: Vec<(std::ops::Range<usize>, &str)> = found.iter().map(|s| (s.words.clone(), s.text.as_str())).collect();
        assert!(texts.contains(&(2..3, " Meccha,")), "{texts:?}");
        assert!(texts.contains(&(4..6, " Kubernetes")), "{texts:?}");
        assert_eq!(suspects(&words("we run Meccha on Kubernetes"), &terms, 8), []);
        assert_eq!(suspects(&words("that is m-e-c-c-h-a and M E C C H"), &terms, 8), []);
        assert_eq!(suspects(&words("a loaf of bread"), &terms, 8), []);
    }
}
