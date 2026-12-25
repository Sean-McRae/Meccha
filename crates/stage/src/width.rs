//! How many columns text takes.
//!
//! Terminals agree on single characters and disagree on clusters of them: a
//! family emoji is one picture of two columns, or four pictures of eight.
//! No table knows which, so [`PROBE`] asks: it draws three samples out of
//! sight and has the terminal report where the cursor went. Until it has
//! answered (or if it never does) clusters count as the standard says.

use std::sync::atomic::{AtomicU8, Ordering};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::{UnicodeWidthChar as _, UnicodeWidthStr as _};

/// Set when the terminal draws the parts of such a cluster one by one.
const JOINED_APART: u8 = 1;
const TONED_APART: u8 = 2;
/// Set when a symbol asked to be an emoji stays one column wide.
const EMOJI_NARROW: u8 = 4;

static MODE: AtomicU8 = AtomicU8::new(0);

/// Three samples, each drawn from the first column of the row and followed
/// by a request for the cursor's place; then the row is erased. Send it with
/// the cursor on an empty row of the live region. The terminal answers three
/// times on its input, with `CSI row ; column R`.
pub const PROBE: &str = concat!(
    "\r\x1b[8m\u{1F469}\u{200D}\u{1F469}\u{200D}\u{1F467}\x1b[6n",
    "\r\x1b[2K\u{1F44D}\u{1F3FD}\x1b[6n",
    "\r\x1b[2K\u{2764}\u{FE0F}\x1b[6n",
    "\r\x1b[2K\x1b[0m"
);
pub const PROBE_ANSWERS: usize = 3;

/// Settle how clusters count from the columns (from 1) the terminal
/// reported for [`PROBE`], in order.
pub fn answer(columns: [usize; PROBE_ANSWERS]) {
    let [joined, toned, emoji] = columns;
    let mut mode = 0;
    if joined > 3 {
        mode |= JOINED_APART;
    }
    if toned > 3 {
        mode |= TONED_APART;
    }
    if emoji == 2 {
        mode |= EMOJI_NARROW;
    }
    MODE.store(mode, Ordering::Relaxed);
}

fn char_columns(ch: char) -> usize {
    ch.width().unwrap_or(0)
}

/// Columns of one grapheme cluster. Control characters take none.
pub fn cluster_width(cluster: &str) -> usize {
    cluster_width_in(cluster, MODE.load(Ordering::Relaxed))
}

fn cluster_width_in(cluster: &str, mode: u8) -> usize {
    let mut chars = cluster.chars();
    let Some(first) = chars.next() else { return 0 };
    if chars.next().is_none() {
        return char_columns(first);
    }
    let sum = || cluster.chars().map(char_columns).sum::<usize>();
    let apart = (mode & JOINED_APART != 0 && cluster.contains('\u{200D}'))
        || (mode & TONED_APART != 0 && cluster.chars().skip(1).any(|c| ('\u{1F3FB}'..='\u{1F3FF}').contains(&c)));
    if apart || (mode & EMOJI_NARROW != 0 && cluster.contains('\u{FE0F}')) {
        return sum();
    }
    // One picture is never wider than two columns; a syllable built from
    // several letters may be, and then every terminal adds them up.
    let whole = cluster.width();
    if cluster.chars().any(|c| matches!(c, '\u{200D}' | '\u{FE0F}' | '\u{1F1E6}'..='\u{1F1FF}' | '\u{1F3FB}'..='\u{1F3FF}')) {
        whole.min(2)
    } else {
        whole
    }
}

/// Columns of plain text (no escape sequences).
pub fn str_width(text: &str) -> usize {
    if text.is_ascii() {
        return text.bytes().filter(|b| !b.is_ascii_control()).count();
    }
    text.graphemes(true).map(cluster_width).sum()
}

/// Columns of text that may carry escape sequences.
pub fn visible_width(text: &str) -> usize {
    if !text.contains('\x1b') {
        return str_width(text);
    }
    let mut width = 0;
    let mut rest = text;
    while let Some(at) = rest.find('\x1b') {
        width += str_width(&rest[..at]);
        rest = &rest[at + escape_len(&rest[at..])..];
    }
    width + str_width(rest)
}

/// Bytes of the escape sequence `text` starts with; 0 when it does not.
pub fn escape_len(text: &str) -> usize {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&0x1b) {
        return 0;
    }
    match bytes.get(1) {
        Some(b'[') => bytes[2..].iter().position(|b| (0x40..=0x7e).contains(b)).map_or(bytes.len(), |n| n + 3),
        Some(b']' | b'P' | b'_' | b'^' | b'X') => {
            let mut at = 2;
            while at < bytes.len() {
                match bytes[at] {
                    0x07 => return at + 1,
                    0x1b if bytes.get(at + 1) == Some(&b'\\') => return at + 2,
                    _ => at += 1,
                }
            }
            bytes.len()
        }
        Some(b'(' | b')' | b'*' | b'+' | b'#' | b'%' | b' ') => 2 + text[2..].chars().next().map_or(0, char::len_utf8),
        Some(_) => 1 + text[1..].chars().next().map_or(0, char::len_utf8),
        None => 1,
    }
}

/// The grapheme clusters of `text` with the byte each starts at.
pub fn clusters(text: &str) -> impl DoubleEndedIterator<Item = (usize, &str)> {
    text.grapheme_indices(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAMILY: &str = "\u{1F469}\u{200D}\u{1F469}\u{200D}\u{1F467}";
    const THUMB: &str = "\u{1F44D}\u{1F3FD}";
    const HEART: &str = "\u{2764}\u{FE0F}";

    #[test]
    fn clusters_count_as_the_terminal_draws_them() {
        let widths = |mode| [FAMILY, THUMB, HEART].map(|c| cluster_width_in(c, mode));
        assert_eq!(widths(0), [2, 2, 2]);
        assert_eq!(widths(JOINED_APART), [6, 2, 2]);
        assert_eq!(widths(TONED_APART), [2, 4, 2]);
        assert_eq!(widths(EMOJI_NARROW), [2, 2, 1]);
        for (text, columns) in [("e\u{301}", 1), ("日本", 4), ("\u{1F1EB}\u{1F1F7}", 2), ("a\u{200B}b", 2), ("한글", 4), ("─…●", 3)] {
            assert_eq!(str_width(text), columns, "{text:?}");
        }
    }

    #[test]
    fn escape_sequences_take_no_columns() {
        for (text, columns) in [
            ("\x1b[1;31mred\x1b[0m", 3),
            ("\x1b]8;;https://a.b\x1b\\link\x1b]8;;\x07", 4),
            ("\x1b(Bab", 2),
            ("cut\x1b[3", 3),
            ("\x1b", 0),
            ("日\x1b[0m\u{301}", 2),
        ] {
            assert_eq!(visible_width(text), columns, "{text:?}");
        }
    }
}
