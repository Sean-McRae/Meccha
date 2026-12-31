//! Text cut into the pieces a voice was taught with, from the `tokenizer.json`
//! that comes with it: the cut whose pieces are the likeliest together
//! (a unigram model with bytes for what it has no piece for).

use std::collections::HashMap;

use serde::Deserialize;

/// Stands for a space, and before the first word.
const SPACE: char = '\u{2581}';

pub struct Pieces {
    known: HashMap<String, (u32, f64)>,
    /// The longest one, in bytes.
    longest: usize,
    /// What a sign costs that has no piece of its own.
    unknown: f64,
}

#[derive(Deserialize)]
struct File {
    model: Model,
}

#[derive(Deserialize)]
struct Model {
    vocab: Vec<(String, f64)>,
}

impl Pieces {
    /// None when the file is not one of these.
    pub fn read(json: &[u8]) -> Option<Pieces> {
        let vocab = serde_json::from_slice::<File>(json).ok()?.model.vocab;
        let unknown = vocab.iter().map(|(_, score)| *score).fold(0.0, f64::min) - 10.0;
        let longest = vocab.iter().map(|(piece, _)| piece.len()).max()?;
        let known = (0..).zip(vocab).map(|(id, (piece, score))| (piece, (id, score))).collect();
        Some(Pieces { known, longest, unknown })
    }

    pub fn cut(&self, text: &str) -> Vec<u32> {
        let mut out = Vec::new();
        if text.is_empty() {
            return out;
        }
        let text = format!("{SPACE}{}", text.replace(' ', "\u{2581}"));
        // A word begins at each space.
        let mut from = 0;
        for (at, _) in text.match_indices(SPACE).skip(1) {
            self.word(&text[from..at], &mut out);
            from = at;
        }
        self.word(&text[from..], &mut out);
        out
    }

    fn word(&self, word: &str, out: &mut Vec<u32>) {
        // For every place in the word: how likely the best cut up to it is,
        // where its last piece begins, and which one that is.
        let mut best: Vec<Option<(f64, usize, Option<u32>)>> = vec![None; word.len() + 1];
        best[0] = Some((0.0, 0, None));
        for (at, c) in word.char_indices() {
            let Some((so_far, ..)) = best[at] else { continue };
            let mut offer = |end: usize, score: f64, id: Option<u32>| {
                if best[end].is_none_or(|(known, ..)| score > known) {
                    best[end] = Some((score, at, id));
                }
            };
            let next = at + c.len_utf8();
            for end in (next..=word.len().min(at + self.longest)).filter(|end| word.is_char_boundary(*end)) {
                if let Some((id, score)) = self.known.get(&word[at..end]) {
                    offer(end, so_far + score, Some(*id));
                }
            }
            if !self.known.contains_key(&word[at..next]) {
                offer(next, so_far + self.unknown, None);
            }
        }
        let first = out.len();
        let mut end = word.len();
        while end > 0 {
            let Some((_, from, id)) = best[end] else { break };
            match id {
                Some(id) => out.push(id),
                None => {
                    let byte = |b: &u8| self.known.get(&format!("<0x{b:02X}>")).map(|(id, _)| *id);
                    out.extend(word.as_bytes()[from..end].iter().rev().filter_map(byte));
                }
            }
            end = from;
        }
        out[first..].reverse();
    }

    /// The text again.
    pub fn join(&self, ids: &[u32]) -> String {
        let names: HashMap<u32, &str> = self.known.iter().map(|(piece, (id, _))| (*id, piece.as_str())).collect();
        let mut bytes = Vec::new();
        for piece in ids.iter().filter_map(|id| names.get(id)) {
            match piece.strip_prefix("<0x").and_then(|p| u8::from_str_radix(p.strip_suffix('>')?, 16).ok()) {
                Some(byte) => bytes.push(byte),
                None => bytes.extend(piece.replace(SPACE, " ").bytes()),
            }
        }
        String::from_utf8_lossy(&bytes).trim_start().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_likeliest_pieces_are_taken_and_bytes_for_the_rest() {
        let vocab = r#"[["<unk>",0],["▁",-3],["▁a",-2],["b",-4],["ab",-3],["▁ab",-4.5],["c",-5],["<0xC3>",-9],["<0xA9>",-9]]"#;
        let pieces = Pieces::read(format!(r#"{{"version":"1.0","model":{{"type":"Unigram","vocab":{vocab}}}}}"#).as_bytes()).unwrap();
        assert_eq!(pieces.cut("ab"), [5]);
        assert_eq!(pieces.cut(" abc  c"), [1, 5, 6, 1, 1, 6]);
        assert!(pieces.cut("").is_empty());
        assert_eq!(pieces.cut("aé"), [2, 7, 8]);
        assert_eq!(pieces.join(&pieces.cut("ab aé")), "ab aé");
        assert!(Pieces::read(b"{}").is_none());
    }
}
