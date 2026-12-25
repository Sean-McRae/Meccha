//! Text from programs, files and the web, without what a terminal obeys.
//!
//! [`clean`] leaves what a terminal would have shown in the end (a progress
//! bar's last state, not every state); [`strip`] only takes out what is not
//! text. Neither is for text someone must judge: there, nothing may vanish.

use crate::width::escape_len;

/// Characters that change the order of the text around them on screen.
fn reorders(ch: char) -> bool {
    matches!(ch, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{061C}')
}

/// Columns between tab stops.
const TAB: usize = 8;

#[derive(Default, Clone)]
struct Slot {
    /// The characters of this column; empty for the second column of a wide
    /// one.
    text: String,
}

#[derive(Default)]
struct Screen {
    rows: Vec<Vec<Slot>>,
    row: usize,
    col: usize,
}

impl Screen {
    fn line(&mut self) -> &mut Vec<Slot> {
        if self.rows.len() <= self.row {
            self.rows.resize_with(self.row + 1, Vec::new);
        }
        &mut self.rows[self.row]
    }

    fn put(&mut self, ch: char) {
        let width = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        let col = self.col;
        let line = self.line();
        if width == 0 {
            // Joins what stands before it.
            let last = line[..col.min(line.len())].iter().rposition(|s| !s.text.is_empty());
            match last {
                Some(at) => line[at].text.push(ch),
                None => line.insert(0, Slot { text: ch.to_string() }),
            }
            return;
        }
        if line.len() < col {
            line.resize(col, Slot { text: " ".into() });
        }
        for part in 0..width {
            let slot = Slot { text: if part == 0 { ch.to_string() } else { String::new() } };
            match line.get_mut(col + part) {
                Some(old) => *old = slot,
                None => line.push(slot),
            }
        }
        self.col += width;
    }

    /// `CSI params final`: moves within the text and erasing. The rest
    /// (colors, modes, places on a screen that is not there) is dropped.
    fn control(&mut self, params: &str, last: u8) {
        let n = params.split(';').next().unwrap_or("").parse::<usize>().ok();
        let by = n.unwrap_or(1).clamp(1, 1000);
        let col = self.col;
        match last {
            b'A' => self.row = self.row.saturating_sub(by),
            b'B' => self.row = (self.row + by).min(self.rows.len().saturating_sub(1).max(self.row)),
            // (No row is that long: a move far out must not fill memory.)
            b'C' => self.col = (col + by).min(col.max(400)),
            b'D' => self.col = col.saturating_sub(by),
            b'E' => (self.row, self.col) = ((self.row + by).min(self.rows.len().saturating_sub(1).max(self.row)), 0),
            b'F' => (self.row, self.col) = (self.row.saturating_sub(by), 0),
            b'G' => self.col = by - 1,
            b'K' => match n.unwrap_or(0) {
                0 => self.line().truncate(col),
                1 => self.line().iter_mut().take(col + 1).for_each(|s| s.text = " ".into()),
                _ => self.line().clear(),
            },
            b'J' if n.unwrap_or(0) == 0 && self.row + 1 < self.rows.len() => {
                self.line().truncate(col);
                let row = self.row;
                self.rows[row + 1..].iter_mut().for_each(Vec::clear);
            }
            _ => {}
        }
    }
}

/// What `text` would have left on a screen of endless width: escape
/// sequences and control characters are gone, `\r`, backspace and moves
/// within the text have done their work, tabs are spaces up to the next
/// multiple of eight columns. Lines stay lines.
pub fn clean(text: &str) -> String {
    let odd = |c: char| (c.is_control() && c != '\n') || reorders(c);
    if !text.contains(odd) {
        return text.to_string();
    }
    if !text.contains(|c| odd(c) && c != '\t') {
        return expand_tabs(text);
    }
    let mut screen = Screen::default();
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        let mut len = ch.len_utf8();
        match ch {
            '\x1b' => {
                len = escape_len(rest);
                let sequence = rest[..len].as_bytes();
                if sequence.get(1) == Some(&b'[') && sequence.len() > 2 && sequence[len - 1].is_ascii() {
                    screen.control(&rest[2..len - 1], sequence[len - 1]);
                }
            }
            // One-character forms of the string sequences and of `ESC [`.
            '\u{9b}' => {
                let end = rest[len..].find(|c| ('\u{40}'..='\u{7e}').contains(&c)).map_or(rest.len(), |n| len + n + 1);
                if end > len && rest.as_bytes()[end - 1].is_ascii() {
                    screen.control(&rest[len..end - 1], rest.as_bytes()[end - 1]);
                }
                len = end;
            }
            '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}' => {
                len = rest.find(['\u{07}', '\u{9c}']).map_or(rest.len(), |n| n + rest[n..].chars().next().map_or(0, char::len_utf8));
            }
            '\n' => {
                screen.line();
                screen.row += 1;
                screen.col = 0;
                screen.line();
            }
            '\r' => screen.col = 0,
            '\x08' => screen.col = screen.col.saturating_sub(1),
            '\t' => {
                let to = (screen.col / TAB + 1) * TAB;
                let line = screen.line();
                if line.len() < to {
                    line.resize(to, Slot { text: " ".into() });
                }
                screen.col = to;
            }
            c if c.is_control() || reorders(c) => {}
            c => screen.put(c),
        }
        rest = &rest[len..];
    }
    let mut out = String::with_capacity(text.len());
    for (index, row) in screen.rows.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        row.iter().for_each(|slot| out.push_str(&slot.text));
    }
    out
}

/// Tabs as spaces up to the next stop, in text with nothing else to do.
fn expand_tabs(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        let mut col = 0;
        for (part, piece) in line.split('\t').enumerate() {
            if part > 0 {
                let to = (col / TAB + 1) * TAB;
                out.extend(std::iter::repeat_n(' ', to - col));
                col = to;
            }
            out.push_str(piece);
            col += crate::width::str_width(piece);
        }
    }
    out
}

/// `text` without escape sequences and control characters, everything else
/// (tabs, too) as it was: for text someone put into an input field.
pub fn strip(text: &str) -> String {
    if !text.contains(|c: char| c.is_control() && c != '\n' && c != '\t') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        let mut len = ch.len_utf8();
        match ch {
            '\x1b' => len = escape_len(rest),
            '\u{9b}' => len = rest[len..].find(|c| ('\u{40}'..='\u{7e}').contains(&c)).map_or(rest.len(), |n| len + n + 1),
            '\n' | '\t' => out.push(ch),
            c if c.is_control() => {}
            c => out.push(c),
        }
        rest = &rest[len..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_reads_as_the_terminal_left_it() {
        for (raw, shown) in [
            ("plain\ntext", "plain\ntext"),
            ("\x1b[1;32mok\x1b[0m \x1b(Bdone", "ok done"),
            ("10%\r 55%\r100%", "100%"),
            ("Downloading\r\x1b[Kdone", "done"),
            ("line\r\nnext\r\n", "line\nnext\n"),
            ("a\tb\n1234567\tc\n12345678\td", "a       b\n1234567 c\n12345678        d"),
            ("日\tx", "日      x"),
            ("spin |\x08/\x08-", "spin -"),
            ("bold: b\x08bo\x08o", "bold: bo"),
            ("one\ntwo\x1b[1A\x1b[2K\rONE\n", "ONE\ntwo"),
            // Titles, links and other strings, however they end.
            ("\x1b]0;title\x07a\x1b]8;;http://x\x1b\\link\x1b]8;;\x1b\\", "alink"),
            ("\x1bP1$r0m\x1b\\b\u{9b}31mc\u{9d}title\u{9c}d", "bcd"),
            ("evil\u{202E}txt.exe", "eviltxt.exe"),
            ("e\u{301}\x1b[0m!", "e\u{301}!"),
            ("half\x1b[3", "half"),
            ("half\x1b", "half"),
            ("日本\r語", "語本"),
        ] {
            assert_eq!(clean(raw), shown, "{raw:?}");
        }
    }

    #[test]
    fn nothing_a_terminal_obeys_is_left() {
        use rand::RngExt as _;
        let parts = ["\x1b", "[", "]", "0", ";", "m", "K", "A", "J", "\u{9b}", "\u{90}", "\x07", "\\", "\r", "\n", "\t", "\x08", "a", "日", "\u{301}", "\u{202E}", "\u{9c}", "9999", "C"];
        let mut rng = rand::rng();
        for _ in 0..20_000 {
            let raw: String = (0..rng.random_range(1..14)).map(|_| parts[rng.random_range(0..parts.len())]).collect();
            for shown in [clean(&raw), strip(&raw)] {
                assert!(!shown.contains(|c: char| c.is_control() && c != '\n' && c != '\t'), "{raw:?} gave {shown:?}");
            }
        }
    }

    #[test]
    fn a_move_far_out_does_not_fill_memory() {
        assert!(clean(&format!("{}x", "\x1b[999C".repeat(1000))).len() < 1000);
    }
}
