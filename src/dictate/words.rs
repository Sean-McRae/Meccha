//! Spoken words inside typed text: how they join it, which of them are
//! still changing or doubtful, and how those marks survive editing.

use crate::input::{Key, LineEditor};
use crate::theme;
use crate::voice::Word;
use std::ops::Range;

/// The spaces words need between `before` and `after`: a word never runs
/// into its neighbour, punctuation stays attached, and scripts written
/// without spaces get none.
fn spaces(before: &str, words: &str, after: &str) -> (bool, bool) {
    let closing = |c: char| matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '%' | '…');
    let opening = |text: &str| {
        let mut back = text.chars().rev();
        match back.next() {
            Some('(' | '[' | '{' | '<' | '/' | '@' | '#') => true,
            // A quote opens when nothing is attached before it.
            Some('"' | '\'' | '`') => back.next().is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '[' | '{')),
            _ => false,
        }
    };
    let unspaced = |a: char, b: char| theme::breaks_anywhere(a) || theme::breaks_anywhere(b);
    let (Some(first), Some(last)) = (words.chars().next(), words.chars().next_back()) else { return (false, false) };
    let lead = before.chars().next_back().is_some_and(|c| !c.is_whitespace() && !unspaced(c, first)) && !closing(first) && !opening(before);
    let trail = after.chars().next().is_some_and(|c| !c.is_whitespace() && !closing(c) && !matches!(c, '"' | '\'' | '`') && !unspaced(last, c));
    (lead, trail)
}

/// Insert `words` at the cursor, which ends up right after them. Returns how
/// many bytes in front of them were added.
pub(crate) fn insert(editor: &mut LineEditor, words: &str) -> usize {
    if words.is_empty() {
        return 0;
    }
    let (lead, trail) = spaces(&editor.text[..editor.cursor], words, &editor.text[editor.cursor..]);
    if lead {
        editor.insert_text(" ");
    }
    editor.insert_text(words);
    if trail {
        let at = editor.cursor;
        editor.text.insert(at, ' ');
    }
    usize::from(lead)
}

/// `words` with the spaces they need between `before` and `after`.
pub(crate) fn joined(before: &str, words: &str, after: &str) -> String {
    let (lead, trail) = spaces(before, words, after);
    format!("{}{words}{}", if lead { " " } else { "" }, if trail { " " } else { "" })
}

/// Typing that takes over from speech begins a new word: the person had no
/// way to put the space there. True when one is needed before `key`.
pub(crate) fn space_before(before: &str, key: &Key) -> bool {
    let first = match key {
        Key::Char(ch) => Some(*ch),
        Key::Paste(text) => text.chars().next(),
        _ => None,
    };
    first.is_some_and(|ch| ch.is_alphanumeric() && spaces(before, ch.encode_utf8(&mut [0; 4]), "").0)
}

/// Byte ranges of the words in `text` the engine was unsure about, without
/// the punctuation around them.
pub(crate) fn doubtful(text: &str, words: &[Word], below: f32) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut from = 0;
    for word in words {
        let bare = word.text.trim();
        let Some(at) = text[from..].find(bare).filter(|_| !bare.is_empty()) else { continue };
        let start = from + at;
        from = start + bare.len();
        if word.confidence.is_some_and(|c| c < below) {
            let inner = bare.trim_matches(|c: char| !c.is_alphanumeric());
            if let Some(skip) = bare.find(inner).filter(|_| !inner.is_empty()) {
                ranges.push(start + skip..start + skip + inner.len());
            }
        }
    }
    ranges
}

/// Marked words of a text that is being edited. An edit moves the marks
/// after it and removes the ones it touches.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Doubts {
    text: String,
    ranges: Vec<Range<usize>>,
    /// The one Tab went to: typing replaces it.
    picked: Option<usize>,
}

impl Doubts {
    pub(crate) const fn new() -> Self {
        Self { text: String::new(), ranges: Vec::new(), picked: None }
    }

    pub(crate) fn mark(&mut self, text: &str, ranges: impl IntoIterator<Item = Range<usize>>) {
        self.follow(text);
        self.text = text.to_string();
        self.ranges.extend(ranges.into_iter().filter(|r| !r.is_empty()));
        self.ranges.sort_by_key(|r| r.start);
    }

    /// Take over the marks of another field whose text ends up in this one.
    pub(crate) fn merge(&mut self, other: &Doubts, text: &str) {
        let mut other = other.clone();
        other.follow(text);
        self.follow(text);
        other.ranges.retain(|r| !self.ranges.contains(r));
        self.mark(text, other.ranges);
    }

    pub(crate) fn ranges(&self) -> &[Range<usize>] {
        &self.ranges
    }

    pub(crate) fn picked(&self) -> Option<Range<usize>> {
        self.ranges.get(self.picked?).cloned()
    }

    pub(crate) fn unpick(&mut self) {
        self.picked = None;
    }

    /// Follow the text to what it reads now.
    pub(crate) fn follow(&mut self, text: &str) {
        if self.ranges.is_empty() || self.text == text {
            return;
        }
        let same = |a: &mut dyn Iterator<Item = char>, b: &mut dyn Iterator<Item = char>| -> usize {
            a.zip(b).take_while(|(x, y)| x == y).map(|(x, _)| x.len_utf8()).sum()
        };
        let head = same(&mut self.text.chars(), &mut text.chars());
        let tail = same(&mut self.text[head..].chars().rev(), &mut text[head..].chars().rev());
        let (old_end, new_end) = (self.text.len() - tail, text.len() - tail);
        let added = &text[head..new_end];
        let sticks = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        let picked = self.picked();
        self.ranges = std::mem::take(&mut self.ranges)
            .into_iter()
            .filter_map(|r| {
                let before = r.end < head || (r.end == head && !sticks(added.chars().next()));
                let after = r.start > old_end || (r.start == old_end && !sticks(added.chars().next_back()));
                if before {
                    Some(r)
                } else if after {
                    Some(r.start - old_end + new_end..r.end - old_end + new_end)
                } else {
                    None
                }
            })
            .collect();
        self.picked = picked.and_then(|p| self.ranges.iter().position(|r| *r == p));
        self.text = text.to_string();
    }

    /// Go to the next marked word after the cursor (around the end), and
    /// return where the cursor belongs: just after it.
    pub(crate) fn pick_next(&mut self, text: &str, cursor: usize) -> Option<usize> {
        self.follow(text);
        if self.ranges.is_empty() {
            return None;
        }
        let next = match self.picked {
            Some(at) => (at + 1) % self.ranges.len(),
            None => self.ranges.iter().position(|r| r.start >= cursor).unwrap_or(0),
        };
        self.picked = Some(next);
        Some(self.ranges[next].end)
    }
}

/// How a run of a field's text is drawn, other than plainly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Look {
    /// May still be replaced by the engine.
    Changing,
    /// The engine was unsure.
    Doubt,
    /// The doubtful word that typing replaces.
    Picked,
}

/// A field's text as it is drawn.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Shown {
    pub text: String,
    pub cursor: usize,
    pub marks: Vec<(Range<usize>, Look)>,
}

impl Shown {
    pub(crate) fn of(editor: &LineEditor) -> Self {
        let mut doubts = editor.doubts.clone();
        doubts.follow(&editor.text);
        Self { text: editor.text.clone(), cursor: editor.cursor, marks: marks(&doubts) }
    }
}

pub(crate) fn marks(doubts: &Doubts) -> Vec<(Range<usize>, Look)> {
    let picked = doubts.picked();
    doubts.ranges().iter().map(|r| (r.clone(), if Some(r) == picked.as_ref() { Look::Picked } else { Look::Doubt })).collect()
}

/// `text`, which starts at byte `from` of the field, with its marks.
/// `plain` paints what has none.
pub(crate) fn paint(text: &str, from: usize, marks: &[(Range<usize>, Look)], color: bool, plain: &dyn Fn(&str) -> String) -> String {
    let mut out = String::new();
    let mut at = 0;
    for (range, look) in marks {
        let start = range.start.saturating_sub(from).clamp(at, text.len());
        let end = range.end.saturating_sub(from).clamp(start, text.len());
        if start == end || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            continue;
        }
        if at < start {
            out.push_str(&plain(&text[at..start]));
        }
        let run = &text[start..end];
        out.push_str(&match look {
            Look::Changing => theme::paint_hex(theme::MUTED, run, color),
            Look::Doubt => theme::style_hex(Some(theme::TEXT), None, "4", run, color),
            Look::Picked => theme::style_hex(Some(theme::TEXT), None, "7", run, color),
        });
        at = end;
    }
    if at < text.len() {
        out.push_str(&plain(&text[at..]));
    }
    out
}

/// What the footer says about doubtful words, if there are any.
pub(crate) fn hint(doubts: &Doubts) -> Option<String> {
    match (doubts.ranges().len(), doubts.picked().is_some()) {
        (0, _) => None,
        (1, true) => Some("type to replace it · enter to send".into()),
        (_, true) => Some("type to replace it · tab for the next".into()),
        (1, false) => Some("1 word to check · tab to go to it".into()),
        (n, false) => Some(format!("{n} words to check · tab to go to them")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(before: &str, words: &str, after: &str) -> String {
        let mut e = LineEditor::multiline();
        e.set(format!("{before}{after}"));
        e.cursor = before.len();
        insert(&mut e, words);
        assert!(e.text[..e.cursor].ends_with(words), "the cursor rests after the words");
        e.text
    }

    #[test]
    fn words_join_what_was_typed() {
        assert_eq!(joined("", "Fix it.", ""), "Fix it.");
        assert_eq!(joined("refactor the parser", "and test it", ""), "refactor the parser and test it");
        assert_eq!(joined("fix ", "the parser", " now"), "fix the parser now");
        assert_eq!(joined("fix", "the parser", "now"), "fix the parser now");
        assert_eq!(joined("see (", "the docs", ")"), "see (the docs)");
        assert_eq!(joined("call it \"", "Widget", "\""), "call it \"Widget\"");
        assert_eq!(joined("say \"hi\"", "twice", ""), "say \"hi\" twice");
        assert_eq!(joined("line one\n", "Line two", ""), "line one\nLine two");
        assert_eq!(joined("wait", ", then go", ""), "wait, then go");
        assert_eq!(joined("修复", "解析器", "吧"), "修复解析器吧");
    }

    #[test]
    fn doubtful_words_are_found_without_their_punctuation() {
        let word = |t: &str, c: f32| Word { text: t.into(), confidence: Some(c) };
        let text = "Run the parser, the \"parse\".";
        let words = [word("Run", 0.9), word("the", 0.2), word("parser,", 0.3), word("the", 0.9), word("\"parse\".", 0.1)];
        let found: Vec<&str> = doubtful(text, &words, 0.5).into_iter().map(|r| &text[r]).collect();
        assert_eq!(found, ["the", "parser", "parse"]);
        assert_eq!(doubtful(text, &words, 0.5)[0], 4..7, "the first \"the\", not the second");
        let unknown = [Word { text: "Run".into(), confidence: None }];
        assert!(doubtful(text, &unknown, 0.5).is_empty());
    }

    #[test]
    fn marks_follow_edits_and_go_when_their_word_is_touched() {
        let text = "alpha beta gamma";
        let mut d = Doubts::default();
        d.mark(text, [0..5, 6..10, 11..16]);
        let read = |d: &Doubts, t: &str| d.ranges().iter().map(|r| t[r.clone()].to_string()).collect::<Vec<_>>();
        let t = "so alpha beta gamma";
        d.follow(t);
        assert_eq!(read(&d, t), ["alpha", "beta", "gamma"]);
        let t = "so alpha bet gamma";
        d.follow(t);
        assert_eq!(read(&d, t), ["alpha", "gamma"]);
        let t = "so alpha bet gammas";
        d.follow(t);
        assert_eq!(read(&d, t), ["alpha"]);
        let t = "so alpha, bet gammas";
        d.follow(t);
        assert_eq!(read(&d, t), ["alpha"], "punctuation after a word leaves it alone");
        d.follow("");
        assert!(d.ranges().is_empty());
    }

    #[test]
    fn tab_visits_each_doubtful_word_in_turn() {
        let text = "alpha beta gamma";
        let mut d = Doubts::default();
        d.mark(text, [0..5, 11..16]);
        assert_eq!(d.pick_next(text, text.len()), Some(5), "around the end");
        assert_eq!(d.pick_next(text, 5), Some(16));
        assert_eq!(d.pick_next(text, 16), Some(5));
        assert_eq!(d.picked(), Some(0..5));
        assert_eq!(hint(&d).unwrap(), "type to replace it · tab for the next");
    }

    #[test]
    fn marks_paint_across_a_wrapped_row() {
        let plain = |t: &str| format!("[{t}]");
        assert_eq!(paint("beta gam", 6, &[(0..2, Look::Doubt), (11..16, Look::Changing)], false, &plain), "[beta ]gam");
    }
}
