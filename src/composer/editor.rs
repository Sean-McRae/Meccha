//! The text field behind every place where a person types: the prompt, an
//! agent's view and the fields of dialogs.
//!
//! It works in whole characters as a reader sees them (an emoji with its
//! joiners is one step), and a paste is one of them ([`super::paste`]).
//! The keys are the ones shells have taught: Ctrl+A/E, Ctrl+B/F, Alt+B/F,
//! Ctrl+D, Ctrl+W/U/K and Alt+D cut, Ctrl+Y puts back, Alt+Y the cut before
//! it, Ctrl+_ undoes.

use super::paste;
use crate::input::{strip_terminal_sequences, Key};
use meccha_stage::width::{cluster_width, clusters};
use std::ops::Range;

/// What the last change was, so that a run of the same is one undo step and
/// cuts in a row are one cut.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Run {
    #[default]
    None,
    Typing,
    Deleting,
    Cutting,
}

/// Cuts kept for Alt+Y.
const CUTS: usize = 16;
/// Steps that can be undone.
const STEPS: usize = 200;

#[derive(Default)]
pub(crate) struct LineEditor {
    pub(crate) text: String,
    pub(crate) cursor: usize,
    /// Pastes keep their newlines, and Home/End/Ctrl+U/Ctrl+K act on the
    /// cursor's line. One line only otherwise (a dialog's field).
    pub(crate) multiline: bool,
    /// Spoken words the engine was unsure of.
    pub(crate) doubts: crate::dictate::words::Doubts,
    /// What was cut, the newest last.
    cuts: Vec<String>,
    /// What Ctrl+Y just put back: where, and which cut.
    yanked: Option<(Range<usize>, usize)>,
    /// Earlier texts, the newest last.
    undo: Vec<(String, usize)>,
    /// The text and cursor as the last key left them.
    left: (String, usize),
    run: Run,
}

/// Byte index of the start of the word before `cursor`, as Ctrl+W cuts it:
/// everything up to the space before it. A paste is a word of its own.
pub(crate) fn delete_word_before(text: &str, cursor: usize) -> usize {
    let head = text[..cursor].trim_end();
    let word = |c: char| !c.is_whitespace() && !paste::is_mark(c);
    match head.char_indices().next_back() {
        Some((at, c)) if paste::is_mark(c) => at,
        _ => head.char_indices().rev().take_while(|(_, c)| word(*c)).last().map_or(head.len(), |(at, _)| at),
    }
}

/// Byte index of the start of the word before `cursor` (Alt+Left): words are
/// letters and digits, so a path is walked piece by piece.
fn word_start_before(text: &str, cursor: usize) -> usize {
    let mut at = cursor;
    let mut inside = false;
    for (i, c) in text[..cursor].char_indices().rev() {
        if paste::is_mark(c) {
            return if inside { at } else { i };
        }
        match (c.is_alphanumeric(), inside) {
            (true, _) => inside = true,
            (false, true) => return at,
            (false, false) => {}
        }
        at = i;
    }
    at
}

/// Byte index just past the word after `cursor` (Alt+Right).
fn word_end_after(text: &str, cursor: usize) -> usize {
    let mut inside = false;
    for (i, c) in text[cursor..].char_indices() {
        if paste::is_mark(c) {
            return cursor + if inside { i } else { i + c.len_utf8() };
        }
        match (c.is_alphanumeric(), inside) {
            (true, _) => inside = true,
            (false, true) => return cursor + i,
            (false, false) => {}
        }
    }
    text.len()
}

fn width(text: &str) -> usize {
    clusters(text).map(|(_, c)| cluster_width(c)).sum()
}

fn cursor_left(cols: usize) -> String {
    if cols == 0 {
        String::new()
    } else {
        format!("\x1b[{cols}D")
    }
}

impl LineEditor {
    pub(crate) fn multiline() -> Self {
        Self { multiline: true, ..Self::default() }
    }

    /// Text for Ctrl+Y that was never in the draft (a cancelled dictation),
    /// or that left it as a whole.
    pub(crate) fn keep_cut(&mut self, text: String) {
        if !text.is_empty() {
            self.cuts.push(text);
            if self.cuts.len() > CUTS {
                self.cuts.remove(0);
            }
        }
    }

    /// Tab: go to the next word marked as doubtful, which typing replaces.
    /// False when there is none.
    pub(crate) fn next_doubt(&mut self) -> bool {
        match self.doubts.pick_next(&self.text, self.cursor) {
            Some(cursor) => {
                self.cursor = cursor;
                true
            }
            None => false,
        }
    }

    /// A key while a doubtful word is picked: text replaces the word,
    /// Backspace removes it (true: the key is used up), anything else
    /// leaves it as it is.
    pub(crate) fn replace_picked(&mut self, key: &Key) -> bool {
        self.doubts.follow(&self.text);
        let Some(range) = self.doubts.picked() else { return false };
        self.doubts.unpick();
        let removes = matches!(key, Key::Backspace | Key::Delete);
        if self.cursor != range.end || !(removes || matches!(key, Key::Char(_) | Key::Paste(_))) {
            return false;
        }
        let word = self.text[range.clone()].to_string();
        self.keep_cut(word);
        self.cursor = range.start;
        self.text.replace_range(range, "");
        removes
    }

    /// Replace the whole text, cursor at the end.
    pub(crate) fn set(&mut self, text: String) {
        self.cursor = text.len();
        self.text = text;
    }

    /// Empty the field; Ctrl+Y brings the text back.
    pub(crate) fn clear(&mut self) {
        let text = std::mem::take(&mut self.text);
        self.cursor = 0;
        self.run = Run::None;
        self.keep_cut(text);
    }

    /// The text leaves the field for good (it was sent): what could be
    /// undone went with it.
    pub(crate) fn take(&mut self) -> String {
        self.cursor = 0;
        self.undo.clear();
        self.left = Default::default();
        self.run = Run::None;
        self.yanked = None;
        self.doubts = Default::default();
        std::mem::take(&mut self.text)
    }

    /// Insert at the cursor.
    pub(crate) fn insert_text(&mut self, s: &str) {
        self.text.insert_str(self.cursor, s);
        self.cursor += s.len();
    }

    /// Start of the cursor's line (0 unless multiline).
    fn line_start(&self) -> usize {
        self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1)
    }

    /// End of the cursor's line.
    fn line_end(&self) -> usize {
        self.text[self.cursor..].find('\n').map_or(self.text.len(), |i| self.cursor + i)
    }

    fn before(&self) -> usize {
        clusters(&self.text[..self.cursor]).next_back().map_or(self.cursor, |(at, _)| at)
    }

    fn after(&self) -> usize {
        clusters(&self.text[self.cursor..]).next().map_or(self.cursor, |(_, c)| self.cursor + c.len())
    }

    /// Move the cursor to the previous (`up`) or next line of a multi-line
    /// draft, keeping its column where the line is long enough. False on
    /// the first (last) line, so the caller can give ↑/↓ their other use.
    /// True when the cursor sits on the last line: ↓ there has no line to
    /// move to, so it can open the agent panel instead.
    pub(crate) fn at_last_line(&self) -> bool {
        !self.text.get(self.cursor..).unwrap_or("").contains('\n')
    }

    pub(crate) fn move_line(&mut self, up: bool) -> bool {
        if !self.multiline {
            return false;
        }
        let start = self.line_start();
        let column = width(&self.text[start..self.cursor]);
        let line = if up {
            let Some(end) = start.checked_sub(1) else { return false };
            self.text[..end].rfind('\n').map_or(0, |i| i + 1)..end
        } else {
            let from = self.line_end() + 1;
            if from > self.text.len() {
                return false;
            }
            from..self.text[from..].find('\n').map_or(self.text.len(), |i| from + i)
        };
        let mut left = column;
        let fits = clusters(&self.text[line.clone()]).take_while(|(_, c)| left.checked_sub(cluster_width(c)).map(|l| left = l).is_some());
        self.cursor = fits.last().map_or(line.start, |(at, c)| line.start + at + c.len());
        true
    }

    fn remove(&mut self, range: Range<usize>) {
        self.cursor = range.start;
        self.text.replace_range(range, "");
    }

    /// Cut `range`, for Ctrl+Y. Cuts one after another add up to one.
    fn cut(&mut self, range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        let text = &self.text[range.clone()];
        match self.cuts.last_mut().filter(|_| self.run == Run::Cutting) {
            Some(last) if range.end <= self.cursor => last.insert_str(0, text),
            Some(last) => last.push_str(text),
            None => {
                let text = text.to_string();
                self.keep_cut(text);
            }
        }
        self.remove(range);
    }

    /// Put a cut back in the place of `over`.
    fn yank(&mut self, over: Range<usize>, which: usize) {
        let text = self.cuts[which].clone();
        self.text.replace_range(over.clone(), &text);
        self.cursor = over.start + text.len();
        self.yanked = Some((over.start..self.cursor, which));
    }

    /// Rewrite the word after the cursor, and go behind it.
    fn recase(&mut self, how: impl Fn(&str) -> String) {
        let end = word_end_after(&self.text, self.cursor);
        let new = how(&self.text[self.cursor..end]);
        self.text.replace_range(self.cursor..end, &new);
        self.cursor += new.len();
    }

    /// Take note of what changed since the last key, as a step to undo.
    fn remember(&mut self, run: Run) {
        let moved = self.left.1 != self.cursor;
        if self.left.0 == self.text {
            self.left.1 = self.cursor;
            if moved || run == Run::None {
                self.run = Run::None;
            }
            return;
        }
        let now = (self.text.clone(), self.cursor);
        let before = std::mem::replace(&mut self.left, now);
        if run != self.run || run == Run::None {
            self.undo.push(before);
            if self.undo.len() > STEPS {
                self.undo.remove(0);
            }
        }
        self.run = run;
    }

    /// Take back the last change. False when there is nothing to undo.
    pub(crate) fn undo(&mut self) -> bool {
        self.remember(Run::None);
        self.run = Run::None;
        let Some((text, cursor)) = self.undo.pop() else { return false };
        self.left = (text.clone(), cursor);
        (self.text, self.cursor) = (text, cursor);
        true
    }

    /// Apply an editing key. Returns the bytes that bring a one-line field
    /// on screen up to date (nothing for the others, which are drawn whole).
    pub(crate) fn apply(&mut self, key: &Key) -> String {
        // Set or moved from outside since the last key: a step of its own.
        if self.left.0 != self.text || self.left.1 != self.cursor {
            self.remember(Run::None);
        }
        let before = self.left.clone();
        let run = self.edit(key);
        self.remember(run);
        if self.multiline {
            String::new()
        } else {
            self.echo(&before.0, before.1)
        }
    }

    fn edit(&mut self, key: &Key) -> Run {
        // (Alt+Y goes on from the last Ctrl+Y only.)
        let yanked = self.yanked.take();
        if self.replace_picked(key) {
            return Run::None;
        }
        match key {
            // A word at a time: the space after one starts the next step.
            Key::Char(ch) => {
                let next = ch.is_whitespace() || !self.text[..self.cursor].ends_with(char::is_whitespace);
                if !next {
                    self.run = Run::None;
                }
                self.insert_text(ch.encode_utf8(&mut [0; 4]));
                return Run::Typing;
            }
            Key::Paste(text) => {
                let text = strip_terminal_sequences(text);
                if self.multiline {
                    self.insert_text(&text);
                } else {
                    let flat: String = text.chars().map(|c| if c == '\n' || c == '\t' { ' ' } else { c }).collect();
                    self.insert_text(&flat);
                }
            }
            Key::Ctrl('y') if !self.cuts.is_empty() => self.yank(self.cursor..self.cursor, self.cuts.len() - 1),
            // Words of a dictation cancelled in another field.
            Key::Ctrl('y') => {
                if let Some(words) = crate::dictate::cut_words(&self.text[..self.cursor], &self.text[self.cursor..]) {
                    self.insert_text(&words);
                }
            }
            Key::Alt('y') => {
                if let Some((range, which)) = yanked {
                    self.yank(range, which.checked_sub(1).unwrap_or(self.cuts.len() - 1));
                }
            }
            Key::Ctrl('_') => {
                self.undo();
            }
            Key::Up => drop(self.move_line(true)),
            Key::Down => drop(self.move_line(false)),
            Key::Backspace | Key::Ctrl('h') => {
                self.remove(self.before()..self.cursor);
                return Run::Deleting;
            }
            Key::Delete | Key::Ctrl('d') => {
                self.remove(self.cursor..self.after());
                return Run::Deleting;
            }
            Key::Left | Key::Ctrl('b') => self.cursor = self.before(),
            Key::Right | Key::Ctrl('f') => self.cursor = self.after(),
            Key::WordLeft => self.cursor = word_start_before(&self.text, self.cursor),
            Key::WordRight => self.cursor = word_end_after(&self.text, self.cursor),
            Key::Home | Key::Ctrl('a') => self.cursor = self.line_start(),
            Key::End | Key::Ctrl('e') => self.cursor = self.line_end(),
            Key::Ctrl('u') => {
                self.cut(self.line_start()..self.cursor);
                return Run::Cutting;
            }
            Key::Ctrl('k') => {
                // At the end of a line, the line break.
                let end = self.line_end();
                self.cut(self.cursor..if end == self.cursor && self.multiline { self.after() } else { end });
                return Run::Cutting;
            }
            Key::Ctrl('w') => {
                self.cut(delete_word_before(&self.text, self.cursor)..self.cursor);
                return Run::Cutting;
            }
            Key::DeleteWordRight => {
                self.cut(self.cursor..word_end_after(&self.text, self.cursor));
                return Run::Cutting;
            }
            Key::Ctrl('t') => self.transpose(),
            Key::Alt('u') => self.recase(str::to_uppercase),
            Key::Alt('l') => self.recase(str::to_lowercase),
            Key::Alt('c') => self.recase(|word| {
                let at = word.find(char::is_alphanumeric).unwrap_or(0);
                let mut rest = word[at..].chars();
                let first = rest.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
                format!("{}{first}{}", &word[..at], rest.as_str().to_lowercase())
            }),
            _ => {}
        }
        Run::None
    }

    /// Swap the characters around the cursor (at the end, the last two).
    fn transpose(&mut self) {
        if self.cursor == self.line_end() {
            self.cursor = self.before();
        }
        let (start, end) = (self.before(), self.after());
        if start < self.line_start() || start == self.cursor || end == self.cursor {
            return;
        }
        let swapped = format!("{}{}", &self.text[self.cursor..end], &self.text[start..self.cursor]);
        self.text.replace_range(start..end, &swapped);
        self.cursor = end;
    }

    /// The bytes that turn a one-line field showing `text`, with the
    /// terminal's cursor at byte `cursor` of it, into what it holds now.
    fn echo(&self, text: &str, cursor: usize) -> String {
        if text == self.text {
            return if self.cursor < cursor {
                cursor_left(width(&text[self.cursor..cursor]))
            } else {
                text[cursor..self.cursor].to_string()
            };
        }
        let same = clusters(text).zip(clusters(&self.text)).take_while(|(a, b)| a == b).last().map_or(0, |((at, c), _)| at + c.len());
        let from = same.min(cursor).min(self.cursor);
        let gone = width(&text[from..]).saturating_sub(width(&self.text[from..]));
        let mut out = cursor_left(width(&text[from..cursor]));
        out.push_str(&self.text[from..]);
        out.push_str(&" ".repeat(gone));
        out.push_str(&cursor_left(width(&self.text[self.cursor..]) + gone));
        out
    }
}

/// A key for a prompt: as [`LineEditor::apply`], but a large paste becomes
/// one mark, and a dragged-in file an @-mention.
pub(crate) fn composer_edit(editor: &mut LineEditor, key: &Key, cwd: &std::path::Path) {
    let text = match key {
        Key::Paste(text) => Key::Paste(crate::input::paste_insert(text, cwd)),
        key => key.clone(),
    };
    editor.apply(&text);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(e: &mut LineEditor, keys: &[Key]) {
        for key in keys {
            e.apply(key);
        }
    }

    fn typed(e: &mut LineEditor, text: &str) {
        for c in text.chars() {
            e.apply(&Key::Char(c));
        }
    }

    #[test]
    fn undo_goes_back_word_by_word_and_over_every_kind_of_change() {
        let mut e = LineEditor::multiline();
        typed(&mut e, "fix the bug");
        press(&mut e, &[Key::Ctrl('_')]);
        assert_eq!(e.text, "fix the ");
        press(&mut e, &[Key::Ctrl('_')]);
        assert_eq!(e.text, "fix ");
        press(&mut e, &[Key::Ctrl('u'), Key::Ctrl('_')]);
        assert_eq!((e.text.as_str(), e.cursor), ("fix ", 4));
        // From outside: a completion, dictated words, a cleared draft.
        e.set("/resume ".into());
        press(&mut e, &[Key::Ctrl('_')]);
        assert_eq!(e.text, "fix ");
        e.clear();
        press(&mut e, &[Key::Ctrl('_')]);
        assert_eq!(e.text, "fix ");
        press(&mut e, &[Key::Backspace, Key::Backspace, Key::Ctrl('_')]);
        assert_eq!(e.text, "fix ", "a run of deletions is one step");
        // What was sent is not undone into the next prompt.
        e.take();
        press(&mut e, &[Key::Ctrl('_')]);
        assert_eq!(e.text, "");
    }

    #[test]
    fn cuts_in_a_row_are_one_and_older_ones_come_back() {
        let mut e = LineEditor::multiline();
        e.set("one two three four".into());
        press(&mut e, &[Key::Ctrl('w'), Key::Ctrl('w'), Key::Ctrl('a'), Key::Ctrl('y')]);
        assert_eq!(e.text, "three fourone two ");
        press(&mut e, &[Key::Ctrl('e'), Key::Ctrl('w'), Key::Ctrl('y'), Key::Alt('y')]);
        assert_eq!(e.text, "three fourone three four");
        // Not after anything else.
        press(&mut e, &[Key::Left, Key::Alt('y')]);
        assert_eq!(e.text, "three fourone three four");
        e.clear();
        press(&mut e, &[Key::Ctrl('y')]);
        assert_eq!(e.text, "three fourone three four", "a cleared draft is a cut");
    }

    #[test]
    fn a_paste_is_moved_over_and_deleted_as_one() {
        let mut e = LineEditor::multiline();
        let mark = paste::store("x\n".repeat(20));
        e.set(format!("see {mark}now"));
        press(&mut e, &[Key::WordLeft]);
        assert_eq!(&e.text[e.cursor..], "now");
        press(&mut e, &[Key::Left]);
        assert_eq!(e.cursor, 4);
        press(&mut e, &[Key::WordRight, Key::Ctrl('w')]);
        assert_eq!(e.text, "see now");
        press(&mut e, &[Key::Ctrl('y'), Key::Backspace]);
        assert_eq!(e.text, "see now");
    }

    #[test]
    fn characters_are_whole_as_a_reader_sees_them() {
        let mut e = LineEditor::multiline();
        e.set("a👩‍👩‍👧e\u{301}".into());
        press(&mut e, &[Key::Left]);
        assert_eq!(&e.text[e.cursor..], "e\u{301}");
        press(&mut e, &[Key::Backspace]);
        assert_eq!(e.text, "ae\u{301}");
        press(&mut e, &[Key::Delete]);
        assert_eq!(e.text, "a");
    }

    #[test]
    fn letters_swap_and_words_change_case() {
        let mut e = LineEditor::multiline();
        e.set("teh".into());
        press(&mut e, &[Key::Ctrl('t')]);
        assert_eq!(e.text, "the");
        e.set("src/main file".into());
        press(&mut e, &[Key::Home, Key::Alt('u'), Key::Alt('c'), Key::Alt('l')]);
        assert_eq!((e.text.as_str(), e.cursor), ("SRC/Main file", 13));
        press(&mut e, &[Key::WordLeft, Key::WordLeft]);
        assert_eq!(e.cursor, 4, "a path is walked piece by piece");
    }
}
