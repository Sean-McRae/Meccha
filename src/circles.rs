//! A model can fall into saying the same again and again. Nothing ends that
//! but the longest answer it may write, which takes minutes. This hears it
//! while it is being written: the end of a thought or an answer is one
//! stretch of text, over and over, word for word.
//!
//! In a thought the round may be long: pages of it come again word for word,
//! until the server ends the thought. Of 975 thoughts of one model 6 did, and
//! from there on half of each was nothing new. No other thought said as much
//! as [`PAGE`] a second time.
//!
//! What is written into a file is never judged: rows of the same are common
//! in data. In whole folders of real source text, tables, tests and
//! generated code (see the tests), only such data looks like a circle.

/// How far back it looks.
const KEEP: usize = 16 * 1024;
/// Looked at again after so much more.
const STEP: usize = 256;
/// The end of the text that has to be found again before it.
const END: usize = 48;
/// So much has to be the same again, and so often.
const LONG: usize = 1_200;
const TIMES: usize = 5;
/// Without a word in it, it is a drawn line or a row of zeros, which may be
/// long.
const LONG_BARE: usize = 12_000;
/// So much of a thought, word for word a second time, is a round of a long
/// circle, and how far back that is looked for.
const PAGE: usize = 1_600;
const KEEP_THOUGHT: usize = 256 * 1024;
/// What a model thinks in some 20 seconds: more than a step needs to be chosen.
const A_STEP: usize = 8_000;

#[derive(Default)]
pub struct Circles {
    text: Vec<u8>,
    /// Bytes since it was last looked at.
    fresh: usize,
    thought: bool,
    /// How much there was of it, and how much there may be.
    heard: usize,
    most: Option<usize>,
}

impl Circles {
    /// Hears a thought, where a round may be pages long.
    pub fn of_a_thought() -> Circles {
        Circles { thought: true, ..Circles::default() }
    }

    /// Hears the thought after one that went in circles. It only has to
    /// choose a step: where it gets long it broods over the same once more, in
    /// other words.
    pub fn of_a_step() -> Circles {
        Circles { most: Some(A_STEP), ..Circles::of_a_thought() }
    }

    /// More of it. True as soon as it goes in a circle.
    pub fn hears(&mut self, more: &str) -> bool {
        self.text.extend_from_slice(more.as_bytes());
        self.fresh += more.len();
        self.heard += more.len();
        if self.most.is_some_and(|most| self.heard > most) {
            return true;
        }
        if self.fresh < STEP {
            return false;
        }
        self.fresh = 0;
        let keep = if self.thought { KEEP_THOUGHT } else { KEEP };
        if self.text.len() > keep * 2 {
            self.text.drain(..self.text.len() - keep);
        }
        found(&self.text, self.thought).is_some()
    }
}

/// Leaves of a circle at the end of `text` its first round.
pub fn once(text: &mut String, thought: bool) {
    let bytes = text.as_bytes();
    let Some((length, same)) = found(bytes, thought) else { return };
    // It may have begun before what was looked at.
    let further = bytes[..bytes.len() - same].iter().rev().zip(bytes[..bytes.len() - same + length].iter().rev()).take_while(|(a, b)| a == b).count();
    let mut end = bytes.len() - same - further + length;
    // What stands before the circle may end as a round does, so the one that is
    // left would lack its last full stop.
    let most = end + length.min(4);
    while !text.is_char_boundary(end) || end < text.len().min(most) && bytes[end].is_ascii() && !bytes[end].is_ascii_alphanumeric() {
        end += 1;
    }
    text.truncate(end);
}

fn found(text: &[u8], thought: bool) -> Option<(usize, usize)> {
    let last = |keep: usize| &text[text.len().saturating_sub(keep)..];
    circle(last(KEEP)).or_else(|| thought.then(|| page(last(KEEP_THOUGHT))).flatten())
}

/// The same as [`circle`], where the last [`PAGE`] stands once before.
fn page(text: &[u8]) -> Option<(usize, usize)> {
    let end = text.len().checked_sub(PAGE).filter(|at| *at > 0)?;
    let last = text[text.len() - 1];
    let at = (0..end).rev().find(|at| text[*at + PAGE - 1] == last && text[*at..*at + PAGE] == text[end..])?;
    let length = end - at;
    let same = text.iter().rev().zip(text.iter().rev().skip(length)).take_while(|(a, b)| a == b).count() + length;
    let words = text[end..].split(|b| !(b.is_ascii_alphabetic() || !b.is_ascii())).any(|word| word.len() >= 3);
    (words || same >= LONG_BARE).then_some((length, same))
}

/// The length of the stretch that `text` ends with again and again, and how
/// much of the end is made of it.
fn circle(text: &[u8]) -> Option<(usize, usize)> {
    let end = text.len().checked_sub(END).filter(|at| *at > 0)?;
    // The nearest place before where the same stands.
    let last = text[text.len() - 1];
    let at = (0..end).rev().find(|at| text[*at + END - 1] == last && text[*at..*at + END] == text[end..])?;
    let length = end - at;
    let same = text.iter().rev().zip(text.iter().rev().skip(length)).take_while(|(a, b)| a == b).count() + length;
    let stretch = &text[text.len() - length..];
    let letters = |b: &u8| b.is_ascii_alphabetic() || !b.is_ascii();
    // Round the corner as well: the stretch may begin inside a word.
    let words = [stretch, stretch].concat().split(|b| !letters(b)).any(|word| word.len() >= 3);
    let long = if words { LONG } else { LONG_BARE };
    (same >= long && same / length >= TIMES).then_some((length, same))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// After how much of `text`, given in small pieces as a model writes it.
    fn found(text: &str) -> Option<usize> {
        heard(Circles::default(), text)
    }

    fn heard(mut circles: Circles, text: &str) -> Option<usize> {
        let mut upto = 0;
        while upto < text.len() {
            let mut next = (upto + 7).min(text.len());
            while !text.is_char_boundary(next) {
                next += 1;
            }
            if circles.hears(&text[upto..next]) {
                return Some(next);
            }
            upto = next;
        }
        None
    }

    fn beginning() -> String {
        (0..60).map(|n| format!("Lamp {n} was made in the year {} and sold for {} crowns. ", 1900 + n, n * 7 + 3)).collect()
    }

    #[test]
    fn a_circle_is_heard_soon() {
        let before = beginning();
        for again in [
            "Wait, let me check that again. ",
            "the ",
            "    assert_eq!(a, b);\n",
            "Noch einmal von vorn: für die Größe zählt der Rand. ",
            "もう一度確認します。",
            "Let me reconsider. The file has to be opened first, then read, and then written, because the order of the steps counts. But wait, it may be another order than that one. ",
        ] {
            let at = found(&format!("{before}{}", again.repeat(6_000 / again.len()))).unwrap_or_else(|| panic!("never: {again}"));
            assert!(at - before.len() <= LONG + 2 * STEP, "after {} characters: {again}", at - before.len());
        }
        assert!(found(&"0, ".repeat(6_000)).is_some(), "in the end also without words");
    }

    /// A model thought 35,000 characters, and then the last 18,000 of them
    /// again, two and a half times, for minutes.
    #[test]
    fn a_thought_that_comes_again_by_the_page_is_heard() {
        let line = |n: usize| format!("Row {n}: the piece can lie on {} or stand on {}, so für diese Reihe {} ways. ", n * 7 % 97, n * 13 % 89, n * n);
        let (before, round): (String, String) = ((0..200).map(line).collect(), (200..480).map(line).collect());
        assert!(round.len() > KEEP, "longer than what is kept of an answer");
        let all = format!("{before}{}", round.repeat(3));
        let first = before.len() + round.len();
        let at = heard(Circles::of_a_thought(), &all).expect("heard");
        assert!(at >= first + PAGE && at <= first + PAGE + 2 * STEP, "{}", at - first);
        assert_eq!(found(&all), None, "an answer may say a page twice");
        for upto in [at, all.len()] {
            let mut text = all[..upto].to_string();
            once(&mut text, true);
            assert!(text.len().abs_diff(first) <= 12, "{} of {first}", text.len());
        }
        // A paragraph that is weighed again is none.
        let some: String = round.chars().take(1_200).collect();
        assert_eq!(heard(Circles::of_a_thought(), &format!("{before}{round}{some}Better so: {some}")), None);
    }

    #[test]
    fn after_a_circle_a_thought_is_short() {
        let long: String = (0..400).map(|n| format!("Lamp {n} was made in the year {}. ", n * 7)).collect();
        assert_eq!(heard(Circles::of_a_thought(), &long), None);
        assert!(heard(Circles::of_a_step(), &long).is_some_and(|at| at > A_STEP && at < A_STEP + 20));
        assert_eq!(heard(Circles::of_a_step(), &long[..A_STEP - 100]), None);
    }

    #[test]
    fn of_a_circle_one_round_is_left() {
        for again in ["Wait, let me check that again. ", "Noch einmal: für die Größe zählt der Rand. "] {
            for rounds in [60, 2_000] {
                let mut text = format!("{}{}", beginning(), again.repeat(rounds));
                once(&mut text, false);
                let left = text.len() - beginning().len();
                assert!(text.starts_with(&beginning()) && left >= again.len() && left < again.len() * 2, "{left} of {rounds} rounds: {again}");
            }
        }
        let mut text = beginning();
        once(&mut text, true);
        assert_eq!(text, beginning());
    }

    #[test]
    fn what_repeats_for_a_reason_is_none() {
        let row = |n: usize| format!("| lamp {n} | {} | in stock |\n", n * 3);
        for text in [
            beginning(),
            (0..400).map(row).collect::<String>(),
            (0..200).map(|n| format!("#[test]\nfn it_adds_{n}() {{\n    assert_eq!(add({n}, 1), {});\n}}\n\n", n + 1)).collect(),
            (0..600).map(|n| format!("{n}\n")).collect(),
            format!("{}\n", "=".repeat(200)).repeat(4),
            "0, ".repeat(1_000),
            "    None,\n".repeat(40),
        ] {
            assert_eq!(found(&text), None, "{}", &text[..60]);
        }
    }

    /// Everything that is written in this repository, as if a model wrote it.
    #[test]
    fn nothing_real_is_one() {
        let (mut files, mut alarms, mut folders) = (0, Vec::new(), vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))]);
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
                if path.is_dir() {
                    if !name.starts_with('.') && !["target", "node_modules"].contains(&name.as_str()) {
                        folders.push(path);
                    }
                } else if name.ends_with(".jsonl") {
                    // Recordings of a stand-in that says the same on purpose.
                } else if let Some(text) = std::fs::read_to_string(&path).ok().filter(|t| t.len() < 60_000) {
                    files += 1;
                    alarms.extend(found(&text).map(|at| (path, at)));
                }
            }
        }
        println!("{files} files, {} taken for a circle", alarms.len());
        assert!(files > 500 && alarms.is_empty(), "{alarms:?}");
    }
}
