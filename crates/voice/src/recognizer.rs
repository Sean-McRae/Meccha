//! The speech model as `live.rs` uses it: sound in, words out, with the
//! person's vocabulary heard again where the text may have missed it.

use std::collections::HashMap;
use std::sync::Arc;

use super::alignment::STEP;
use super::features::RATE;
use super::live::Listener;
use super::model::{Error, Heard, Piece, Request, SpeechModel, Vocabulary};
use super::vad::FRAME;
use super::vocabulary::{prepare, suspects, Suspect, Term};
use super::Word;

/// Terms compared with the sound per pass, and how many of the best the
/// decoder judges as well; each of those costs about one step of it.
const CANDIDATES: usize = 60;
const PLACES: usize = 6;
/// A term is written if half of what it gains in fitting the sound and what
/// it gains as a text come to at least minus this. The sound alone would
/// accept words that rhyme, and the text alone turns down every rare name.
/// Measured: right terms 1 and above, wrong ones in place of a right word
/// -7 and below.
const FAVOUR: f32 = 2.0;

/// This many frames of speech between two words are more than a slow
/// speaker or a loose alignment leaves: about 1.5 seconds.
const SKIPPED: usize = 3 * RATE / 2 / FRAME;

pub struct Recognizer {
    model: Arc<SpeechModel>,
    request: Request,
    /// The previous result, a good guess at the next.
    draft: Vec<Piece>,
    terms: Vec<Term>,
    /// Places judged before, with the words around them: how much likelier
    /// the term is as a text than what was written first.
    pub judged: HashMap<String, f32>,
    /// Speech the model passed over, by its first and last step, and what
    /// it says.
    skipped: Vec<(usize, usize, Vec<Word>)>,
    /// Whether to say when each word was said, and what that was last.
    pub timed: bool,
    hurry: bool,
    times: Vec<(f64, f64)>,
}

impl Recognizer {
    pub fn new(model: Arc<SpeechModel>, request: Request, vocabulary: Vec<String>) -> Recognizer {
        Recognizer { model, request, draft: Vec::new(), terms: prepare(vocabulary), judged: HashMap::new(), skipped: Vec::new(), timed: false, hurry: false, times: Vec::new() }
    }

    /// Writes terms of the vocabulary where they fit what was said better
    /// than what the model wrote first.
    fn with_terms(&mut self, heard: &Heard, mut words: Vec<Word>) -> Result<Vec<Word>, Error> {
        let places = suspects(&words, &self.terms, CANDIDATES);
        if places.is_empty() {
            return Ok(words);
        }
        let Some(now) = self.model.aligner.fit(&words, &heard.evidence) else { return Ok(words) };
        let mut fitting: Vec<(f32, Suspect)> = Vec::new();
        for place in places {
            let mut other = words.clone();
            other.splice(place.words.clone(), [Word { text: place.text.clone(), confidence: None }]);
            // As a text a term is almost never likelier than the first one.
            let gain = self.model.aligner.fit(&other, &heard.evidence).map_or(f32::NEG_INFINITY, |fit| (fit - now) / 2.0);
            if gain + FAVOUR >= 0.0 {
                fitting.push((gain, place));
            }
        }
        fitting.sort_by(|a, b| b.0.total_cmp(&a.0));
        fitting.truncate(PLACES);
        let first: Vec<u32> = self.draft.iter().map(|p| p.token).collect();
        let mut better: Vec<(f32, Suspect)> = Vec::new();
        for (sound, place) in fitting {
            let (start, end) = (place.words.start, place.words.end);
            let around = |range: std::ops::Range<usize>| words[range].iter().map(|w| w.text.as_str()).collect::<String>();
            let key = format!("{}|{}|{}|{}", around(start.saturating_sub(1)..start), around(start..end), around(end..(end + 1).min(words.len())), place.text);
            let text = match self.judged.get(&key) {
                Some(gain) => *gain,
                None => {
                    let text = format!("{}{}{}", around(0..start), place.text, around(end..words.len()));
                    let second = self.model.vocabulary.pieces_of(&text);
                    let same = first.iter().zip(&second).take_while(|(a, b)| a == b).count();
                    let likely = |text: &[u32]| self.model.judge(heard, &self.request, text, same).map(|p| p.iter().sum::<f32>());
                    let gain = likely(&second)? - likely(&first)?;
                    self.judged.insert(key, gain);
                    gain
                }
            };
            if sound + text + FAVOUR >= 0.0 {
                better.push((sound + text, place));
            }
        }
        // Where two terms want the same place, the better one gets it.
        better.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut accepted: Vec<Suspect> = Vec::new();
        for (_, place) in better {
            if !accepted.iter().any(|a| a.words.start < place.words.end && place.words.start < a.words.end) {
                accepted.push(place);
            }
        }
        accepted.sort_by_key(|p| std::cmp::Reverse(p.words.start));
        for place in accepted {
            let sure = words[place.words.clone()].iter().filter_map(|w| w.confidence).reduce(f32::min);
            words.splice(place.words, [Word { text: place.text, confidence: sure }]);
        }
        Ok(words)
    }

    /// Fills in speech the model passed over, by letting it hear only that.
    fn with_skipped(&mut self, heard: &Heard, mut words: Vec<Word>, sound: &[f32], speech: &[bool]) -> Result<Vec<Word>, Error> {
        let steps = (sound.len() as f32 / RATE as f32 / STEP) as usize;
        let times = if words.is_empty() { Some(Vec::new()) } else { self.model.aligner.times(&words, &heard.evidence) };
        let Some(times) = times.filter(|t| !t.is_empty()) else { return Ok(words) };
        let frame = |step: usize| ((step as f32 * STEP * RATE as f32 / FRAME as f32) as usize).min(speech.len());
        let starts = times.iter().map(|t| t.0).chain([steps]);
        let ends = [0].into_iter().chain(times.iter().map(|t| t.1 + 1));
        let gaps: Vec<_> = ends.zip(starts).enumerate().filter(|(_, (from, to))| from < to).collect();
        // From the last, so the places before stay where they are.
        for (place, (from, to)) in gaps.into_iter().rev() {
            let (first, last) = (frame(from), frame(to));
            if speech[first..last].iter().filter(|s| **s).count() < SKIPPED {
                continue;
            }
            let near = |a: usize, b: usize| a.abs_diff(b) <= 3;
            let known = self.skipped.iter().find(|(f, t, _)| near(*f, from) && near(*t, to)).map(|(_, _, words)| words.clone());
            let missing = match known {
                Some(words) => words,
                None => {
                    let part = &sound[first * FRAME..(last * FRAME).min(sound.len())];
                    let Some(heard) = self.model.hear(part, self.hurry)? else { continue };
                    let words = words_of(&self.model, &heard, &self.request)?;
                    self.skipped.retain(|(f, _, _)| !near(*f, from));
                    self.skipped.push((from, to, words.clone()));
                    words
                }
            };
            words.splice(place..place, missing);
        }
        Ok(words)
    }
}

fn words_of(model: &SpeechModel, heard: &Heard, request: &Request) -> Result<Vec<Word>, Error> {
    Ok(words(&model.vocabulary, &model.write(heard, request, &[])?))
}

impl Listener for Recognizer {
    fn transcribe(&mut self, sound: &[f32], speech: &[bool]) -> Result<Vec<Word>, Error> {
        self.times.clear();
        let Some(heard) = self.model.hear(sound, self.hurry)? else { return Ok(Vec::new()) };
        self.draft = self.model.write(&heard, &self.request, &self.draft)?;
        let words = words(&self.model.vocabulary, &self.draft);
        let words = self.with_terms(&heard, words)?;
        let words = self.with_skipped(&heard, words, sound, speech)?;
        self.times.clear();
        if self.timed && !words.is_empty() {
            let steps = self.model.aligner.times(&words, &heard.evidence).unwrap_or_default();
            self.times = steps.into_iter().map(|(from, to)| (from as f64 * STEP as f64, (to + 1) as f64 * STEP as f64)).collect();
        }
        Ok(words)
    }

    fn times(&self) -> Vec<(f64, f64)> {
        self.times.clone()
    }

    fn hurry(&mut self, on: bool) {
        self.hurry = on;
    }

    fn expect(&mut self, words: &[Word]) {
        let text: String = words.iter().map(|w| w.text.as_str()).collect();
        self.draft = self.model.vocabulary.pieces_of(&text).into_iter().map(|token| Piece { token, probability: 1.0 }).collect();
        // The places of these were counted from where the clip began.
        self.skipped.clear();
    }
}

/// Scripts written without spaces: every piece stands alone.
fn stands_alone(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{31f0}'..='\u{31ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{323af}')
}

/// Groups pieces into words. Joined, the words are exactly the text.
pub fn words(vocabulary: &Vocabulary, pieces: &[Piece]) -> Vec<Word> {
    let mut words: Vec<Word> = Vec::new();
    // Bytes of a character split over several pieces.
    let mut bytes: Vec<u8> = Vec::new();
    let mut sure = 1.0f32;
    for (at, piece) in pieces.iter().enumerate() {
        bytes.extend_from_slice(vocabulary.bytes(piece.token));
        sure = sure.min(piece.probability);
        if std::str::from_utf8(&bytes).is_err_and(|e| e.error_len().is_none()) && at + 1 < pieces.len() {
            continue;
        }
        let text = String::from_utf8_lossy(&std::mem::take(&mut bytes)).into_owned();
        let sure = std::mem::replace(&mut sure, 1.0);
        let continues = !text.starts_with(' ') && !text.chars().next().is_some_and(stands_alone);
        match words.last_mut().filter(|_| continues) {
            // The rest of a word is as sure as its least sure piece;
            // punctuation does not make a word doubtful.
            Some(word) => {
                word.text.push_str(&text);
                if text.chars().any(char::is_alphanumeric) {
                    word.confidence = word.confidence.map(|c| c.min(sure));
                }
            }
            None => words.push(Word { text, confidence: Some(sure) }),
        }
    }
    words
}
