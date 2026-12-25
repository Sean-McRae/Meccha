//! Large pastes. In a draft each one is a single character that stands for
//! the whole text, so nothing can edit, split or imitate it; on screen it
//! reads `[Pasted text #1 +150 lines]`.
//!
//! The characters come from the last private plane of Unicode, which no
//! font or keyboard uses; one that arrives from outside is dropped
//! ([`without_marks`]), so a mark in a draft is always one made here.

use std::borrow::Cow;
use std::sync::Mutex;

/// The texts of this session's pastes; `#1` is index 0.
static PASTES: Mutex<Vec<String>> = Mutex::new(Vec::new());

const MARKS: std::ops::RangeInclusive<char> = '\u{100000}'..='\u{10FFFD}';

pub(crate) fn is_mark(c: char) -> bool {
    MARKS.contains(&c)
}

/// The mark in front of byte `at` or behind it: a cluster of its own.
pub(crate) fn mark_of(cluster: &str) -> Option<char> {
    cluster.chars().next().filter(|c| is_mark(*c))
}

fn index(mark: char) -> usize {
    mark as usize - *MARKS.start() as usize
}

fn with<T>(f: impl FnOnce(&mut Vec<String>) -> T) -> T {
    f(&mut PASTES.lock().unwrap_or_else(|p| p.into_inner()))
}

/// Pastes over 8 lines or 800 characters are folded into a mark.
pub(crate) fn is_large(text: &str) -> bool {
    text.lines().count() > 8 || text.chars().count() > 800
}

/// `[Pasted text #1 +150 lines]`.
pub(crate) fn label(id: usize, text: &str) -> String {
    let lines = text.trim_end_matches('\n').lines().count();
    if lines <= 1 {
        format!("[Pasted text #{id}]")
    } else {
        format!("[Pasted text #{id} +{lines} lines]")
    }
}

/// Keep `text` and return its mark: the one it has, when it was pasted
/// before. Out of marks (a million pastes), the text itself.
pub(crate) fn store(text: String) -> String {
    if let Some(at) = with(|pastes| pastes.iter().position(|p| *p == text)) {
        return char::from_u32(*MARKS.start() as u32 + at as u32).map(String::from).unwrap_or(text);
    }
    with(|pastes| match char::from_u32(*MARKS.start() as u32 + pastes.len() as u32).filter(|c| is_mark(*c)) {
        Some(mark) => {
            pastes.push(text);
            mark.to_string()
        }
        None => text,
    })
}

/// How a mark reads on screen.
pub(crate) fn label_of(mark: char) -> Option<String> {
    with(|pastes| pastes.get(index(mark)).map(|text| label(index(mark) + 1, text)))
}

/// The text behind a mark.
pub(crate) fn text_of(mark: char) -> Option<String> {
    with(|pastes| pastes.get(index(mark)).cloned())
}

/// `text` with every mark replaced by what `put` makes of it.
fn each<'a>(text: &'a str, put: impl Fn(char) -> Option<String>) -> Cow<'a, str> {
    if !text.contains(is_mark) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match is_mark(c).then(|| put(c)).flatten() {
            Some(put) => out.push_str(&put),
            None if is_mark(c) => {}
            None => out.push(c),
        }
    }
    Cow::Owned(out)
}

/// A draft as a person reads it: marks as their labels.
pub(crate) fn shown(text: &str) -> String {
    each(text, label_of).into_owned()
}

/// A draft as it is sent: marks as the text they stand for.
pub(crate) fn expand(text: &str) -> String {
    each(text, |mark| text_of(mark).map(|text| text.trim_end_matches('\n').to_string())).into_owned()
}

/// Text from outside, which cannot bring marks of its own.
pub(crate) fn without_marks(text: &str) -> String {
    each(text, |_| None).into_owned()
}

/// `text` was made from `draft` with its marks as labels (by a model or a
/// text editor): put the marks back where their labels still stand. A label
/// the draft had no mark for stays the words it is.
pub(crate) fn marks_back(text: &str, draft: &str) -> String {
    let mut out = without_marks(text);
    for mark in draft.chars().filter(|c| is_mark(*c)) {
        if let Some(label) = label_of(mark) {
            out = out.replacen(&label, mark.encode_utf8(&mut [0; 4]), 1);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paste_is_one_character_that_only_a_paste_can_make() {
        let text: String = (1..=20).map(|i| format!("line {i}\n")).collect();
        let mark = store(text.clone());
        assert_eq!(mark.chars().count(), 1);
        let label = shown(&mark);
        assert!(label.ends_with(" +20 lines]"), "{label}");
        assert_eq!(expand(&format!("see {mark}.")), format!("see {}.", text.trim_end()));
        // The same words typed by hand are only words.
        assert_eq!(expand(&label), label);
        assert_eq!(without_marks(&format!("a{mark}b\u{10FFFD}")), "ab");
        // Through a model or a text editor and back; one that was left out
        // is gone, and nothing else becomes a paste.
        let other = store("x\n".repeat(30));
        let draft = format!("{mark} and {other}");
        assert_eq!(marks_back(&format!("Compare: {}", shown(&draft)), &draft), format!("Compare: {draft}"));
        assert_eq!(marks_back("nothing", &draft), "nothing");
        assert_eq!(marks_back(&format!("{label} {label}"), &mark), format!("{mark} {label}"));
    }

    #[test]
    fn large_pastes_are_folded() {
        let big: String = (1..=150).map(|i| format!("line {i}\n")).collect();
        assert!(is_large(&big));
        assert!(!is_large("a\nb\nc"));
        assert!(is_large(&"x".repeat(801)));
        assert_eq!(label(1, &big), "[Pasted text #1 +150 lines]");
        assert_eq!(label(2, &"x".repeat(900)), "[Pasted text #2]");
    }
}
