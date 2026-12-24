//! When was each word said? The encoder comes with evidence of which sound
//! belongs to which word, apart from the decoder that writes the text. It
//! shows speech the decoder passed over: this model writes one language at a
//! time and may skip what was said in another.

use std::collections::HashMap;
use std::path::Path;

use rten_tensor::prelude::*;
use rten_tensor::Tensor;

use super::model::{join_pairs, Error};
use super::Word;

/// Seconds in one step of the evidence.
pub const STEP: f32 = 0.08;

#[derive(serde::Deserialize)]
struct File {
    vocab: HashMap<String, usize>,
    merges: Vec<(String, String)>,
    blank_id: usize,
}

pub struct Aligner {
    labels: HashMap<String, usize>,
    ranks: HashMap<(String, String), usize>,
    blank: usize,
}

impl Aligner {
    pub fn load(file: &Path) -> Result<Aligner, Error> {
        let file: File = serde_json::from_slice(&std::fs::read(file)?)?;
        Ok(Aligner {
            labels: file.vocab,
            ranks: file.merges.into_iter().enumerate().map(|(rank, pair)| (pair, rank)).collect(),
            blank: file.blank_id,
        })
    }

    fn labels(&self, word: &str) -> Vec<usize> {
        let letters = word.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase);
        let mut parts = vec!["▁".to_string()];
        for letter in letters {
            if self.labels.contains_key(letter.encode_utf8(&mut [0; 4])) {
                parts.push(letter.into());
            } else {
                parts.extend(letter.to_string().bytes().map(|b| format!("<0x{b:02X}>")));
            }
        }
        if parts.len() == 1 {
            return Vec::new();
        }
        let parts = join_pairs(parts, |a, b| self.ranks.get(&(a.into(), b.into())).copied());
        parts.iter().filter_map(|p| self.labels.get(p)).copied().filter(|l| *l != self.blank).collect()
    }

    /// First and last step of each word, by the best path through `evidence`
    /// (steps × labels) that passes every word in order. `None` when there
    /// is more text than sound.
    pub fn times(&self, words: &[Word], evidence: &Tensor<f32>) -> Option<Vec<(usize, usize)>> {
        let spelled: Vec<Vec<usize>> = words.iter().map(|w| self.labels(&w.text)).collect();
        let at = self.follow(&spelled, evidence)?.1;
        let (mut labels, mut end) = (0, 0);
        let mut times = Vec::with_capacity(words.len());
        for word in &spelled {
            let mut start = end;
            if !word.is_empty() {
                start = at.iter().position(|state| *state > 2 * labels)?;
                labels += word.len();
                end = at.iter().rposition(|state| *state < 2 * labels)?;
            }
            times.push((start, end));
        }
        Some(times)
    }

    /// How well the sound fits `words`: a log score that only means something
    /// next to that of other words for the same sound. `None` when there is
    /// more text than sound.
    pub fn fit(&self, words: &[Word], evidence: &Tensor<f32>) -> Option<f32> {
        let spelled: Vec<Vec<usize>> = words.iter().map(|w| self.labels(&w.text)).collect();
        Some(self.follow(&spelled, evidence)?.0)
    }

    /// The score of the best path through all labels, and its states.
    fn follow(&self, spelled: &[Vec<usize>], evidence: &Tensor<f32>) -> Option<(f32, Vec<usize>)> {
        let width = evidence.size(evidence.ndim() - 1);
        // Between any two labels, and at both ends, there may be nothing.
        let mut path = vec![self.blank];
        for label in spelled.iter().flatten() {
            path.extend([*label, self.blank]);
        }
        best_path(&evidence.to_slice(), width, &path)
    }
}

/// The likeliest state of `path` at each step (Viterbi). A state may repeat,
/// go on to the next, or jump over a blank between two different labels.
fn best_path(scores: &[f32], width: usize, path: &[usize]) -> Option<(f32, Vec<usize>)> {
    let steps = scores.len() / width.max(1);
    if steps == 0 || path.len() < 3 {
        return None;
    }
    let mut now = vec![f32::NEG_INFINITY; path.len()];
    now[0] = scores[path[0]];
    now[1] = scores[path[1]];
    let mut moves = vec![0u8; steps * path.len()];
    for step in 1..steps {
        let row = &scores[step * width..(step + 1) * width];
        let mut next = vec![f32::NEG_INFINITY; path.len()];
        for state in 0..path.len() {
            let jump = state >= 2 && state % 2 == 1 && path[state] != path[state - 2];
            let from = [Some(now[state]), (state >= 1).then(|| now[state - 1]), jump.then(|| now[state - 2])];
            let (by, best) = from
                .iter()
                .enumerate()
                .filter_map(|(by, score)| Some((by, (*score)?)))
                .fold((0, f32::NEG_INFINITY), |a, b| if b.1 > a.1 { b } else { a });
            next[state] = best + row[path[state]];
            moves[step * path.len() + state] = by as u8;
        }
        now = next;
    }
    let last = path.len() - 1;
    let mut state = if now[last] >= now[last - 1] { last } else { last - 1 };
    if now[state] == f32::NEG_INFINITY {
        return None;
    }
    let score = now[state];
    let mut at = vec![0; steps];
    for step in (0..steps).rev() {
        at[step] = state;
        state -= moves[step * path.len() + state] as usize;
    }
    Some((score, at))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Labels: 0 blank, 1 "▁a", 2 "▁b".
    fn aligner() -> Aligner {
        let labels = [("▁", 9), ("a", 8), ("b", 7), ("▁a", 1), ("▁b", 2)].map(|(l, n)| (l.to_string(), n));
        let ranks = [(("▁".to_string(), "a".to_string()), 0), (("▁".to_string(), "b".to_string()), 1)];
        Aligner { labels: labels.into(), ranks: ranks.into(), blank: 0 }
    }

    #[test]
    fn words_are_placed_where_the_evidence_is() {
        let said = [0, 1, 1, 0, 0, 0, 0, 2, 0, 1];
        let mut scores = vec![0.0f32; said.len() * 10];
        for (step, label) in said.iter().enumerate() {
            scores[step * 10 + label] = 5.0;
        }
        let evidence = Tensor::from_data(&[1, said.len(), 10], scores);
        let words = |text: &[&str]| text.iter().map(|w| Word { text: w.to_string(), confidence: None }).collect::<Vec<_>>();
        assert_eq!(aligner().times(&words(&[" A", " -", " b,", " a"]), &evidence), Some(vec![(1, 2), (2, 2), (7, 7), (9, 9)]));
        assert_eq!(aligner().times(&words(&[" a"; 30]), &evidence), None);
        assert_eq!(aligner().times(&words(&["..."]), &evidence), None);
        let fit = |text: &[&str]| aligner().fit(&words(text), &evidence).unwrap();
        assert!(fit(&["a", "b", "a"]) > fit(&["a", "a"]) && fit(&["A,", "b", "a"]) == fit(&["a", "b", "a"]));
    }
}
