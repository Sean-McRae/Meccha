//! Styled text as cells, one per column.

use crate::width::{cluster_width, clusters, escape_len};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub fg: Color,
    pub bg: Color,
    /// A bit per attribute, in the order of [`ATTRIBUTES`].
    pub attributes: u8,
}

/// SGR codes of the attributes a cell can have, and what ends each.
const ATTRIBUTES: [(u16, u16); 8] = [(1, 22), (2, 22), (3, 23), (4, 24), (5, 25), (7, 27), (8, 28), (9, 29)];
/// Attributes that show on an empty cell: underline, inverse, strike.
const VISIBLE_WHEN_EMPTY: u8 = 1 << 3 | 1 << 5 | 1 << 7;

impl Style {
    /// Apply the parameters of one `CSI … m`.
    pub fn apply(&mut self, params: &str) {
        let mut codes = params.split(';').map(|p| {
            // `4:3` and the like: a form of the attribute before the colon.
            let mut parts = p.split(':');
            let code = parts.next().unwrap_or("").parse::<u16>().unwrap_or(0);
            if code == 4 && parts.next() == Some("0") { 24 } else { code }
        });
        while let Some(code) = codes.next() {
            match code {
                0 => *self = Style::default(),
                30..=37 => self.fg = Color::Indexed((code - 30) as u8),
                39 => self.fg = Color::Default,
                40..=47 => self.bg = Color::Indexed((code - 40) as u8),
                49 => self.bg = Color::Default,
                90..=97 => self.fg = Color::Indexed((code - 82) as u8),
                100..=107 => self.bg = Color::Indexed((code - 92) as u8),
                38 | 48 => {
                    let mut byte = || codes.next().unwrap_or(0).min(255) as u8;
                    let color = match byte() {
                        5 => Color::Indexed(byte()),
                        2 => Color::Rgb(byte(), byte(), byte()),
                        _ => continue,
                    };
                    if code == 38 { self.fg = color } else { self.bg = color }
                }
                _ => {
                    for (bit, (on, off)) in ATTRIBUTES.iter().enumerate() {
                        if code == *on {
                            self.attributes |= 1 << bit;
                        } else if code == *off {
                            self.attributes &= !(1 << bit);
                        }
                    }
                }
            }
        }
    }

    /// This style where nothing said otherwise.
    fn over(self, base: Style) -> Style {
        let pick = |color, base| if color == Color::Default { base } else { color };
        Style { fg: pick(self.fg, base.fg), bg: pick(self.bg, base.bg), attributes: self.attributes }
    }

    /// The shortest sequence from `from` to this style.
    pub fn write_from(self, from: Style, out: &mut String) {
        if self == from {
            return;
        }
        let mut codes: Vec<String> = Vec::new();
        let mut from = from;
        // Bold and faint end together, so the other is set again.
        if from.attributes & !self.attributes != 0 {
            if self == Style::default() || self.attributes == 0 {
                codes.push("0".into());
                from = Style::default();
            } else {
                for (bit, (_, off)) in ATTRIBUTES.iter().enumerate() {
                    if from.attributes & !self.attributes & (1 << bit) != 0 {
                        codes.push(off.to_string());
                        from.attributes &= if *off == 22 { !3 } else { !(1 << bit) };
                    }
                }
            }
        }
        for (bit, (on, _)) in ATTRIBUTES.iter().enumerate() {
            if self.attributes & !from.attributes & (1 << bit) != 0 {
                codes.push(on.to_string());
            }
        }
        for (color, was, lead) in [(self.fg, from.fg, 30), (self.bg, from.bg, 40)] {
            if color != was {
                codes.push(match color {
                    Color::Default => format!("{}", lead + 9),
                    Color::Indexed(n @ 0..=7) => format!("{}", lead + n),
                    Color::Indexed(n @ 8..=15) => format!("{}", lead + 52 + n),
                    Color::Indexed(n) => format!("{};5;{n}", lead + 8),
                    Color::Rgb(r, g, b) => format!("{};2;{r};{g};{b}", lead + 8),
                });
            }
        }
        out.push_str(&format!("\x1b[{}m", codes.join(";")));
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Glyph {
    Char(char),
    Cluster(Box<str>),
    /// The second column of the glyph before it.
    Tail,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    pub glyph: Glyph,
    pub style: Style,
}

impl Cell {
    fn is_blank(&self) -> bool {
        self.glyph == Glyph::Char(' ') && self.style.bg == Color::Default && self.style.attributes & VISIBLE_WHEN_EMPTY == 0
    }
}

/// One row, as many cells as it is wide. Blank cells at its end are not
/// part of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub cells: Vec<Cell>,
}

impl Row {
    /// Lay out one line of text with SGR styles, in at most `columns`: what
    /// does not fit ends in `…`. Other escape sequences and control
    /// characters are dropped.
    pub fn parse(text: &str, columns: usize) -> Row {
        let mut cells: Vec<Cell> = Vec::with_capacity(text.len().min(256));
        let mut style = Style::default();
        let mut rest = text;
        let mut cut = false;
        'text: while !rest.is_empty() {
            let end = rest.find('\x1b').unwrap_or(rest.len());
            for (_, cluster) in clusters(&rest[..end]) {
                let width = cluster_width(cluster);
                if width == 0 {
                    // Something that joins the glyph before it.
                    if let Some(cell) = cells.iter_mut().rev().find(|c| c.glyph != Glyph::Tail) {
                        let more: String = cluster.chars().filter(|c| !c.is_control()).collect();
                        if !more.is_empty() {
                            let mut text = String::new();
                            write_glyph(&cell.glyph, &mut text);
                            cell.glyph = Glyph::Cluster((text + &more).into());
                        }
                    }
                    continue;
                }
                if cells.len() + width > columns {
                    cut = true;
                    break 'text;
                }
                let mut chars = cluster.chars();
                let glyph = match (chars.next(), chars.next()) {
                    (Some(only), None) => Glyph::Char(only),
                    _ => Glyph::Cluster(cluster.into()),
                };
                cells.push(Cell { glyph, style });
                cells.extend((1..width).map(|_| Cell { glyph: Glyph::Tail, style }));
            }
            rest = &rest[end..];
            if rest.is_empty() {
                break;
            }
            let len = escape_len(rest);
            if let Some(params) = rest[..len].strip_prefix("\x1b[").and_then(|s| s.strip_suffix('m')) {
                style.apply(params);
            }
            rest = &rest[len..];
        }
        if cut && columns > 0 {
            while cells.len() >= columns {
                // A wide glyph goes whole.
                while cells.pop().is_some_and(|c| c.glyph == Glyph::Tail) {}
            }
            let style = cells.last().map_or(style, |c| c.style);
            cells.push(Cell { glyph: Glyph::Char('…'), style });
        }
        while cells.last().is_some_and(Cell::is_blank) {
            cells.pop();
        }
        Row { cells }
    }

    pub fn width(&self) -> usize {
        self.cells.len()
    }

    /// The row on a background of its own: `base` shows wherever the text
    /// has no color.
    pub fn over(mut self, base: Style) -> Row {
        if base != Style::default() {
            self.cells.iter_mut().for_each(|c| c.style = c.style.over(base));
        }
        self
    }

    /// Rows it takes on a terminal of `columns` that wraps it, when it was
    /// written on a wider one.
    pub fn rows_at(&self, columns: usize) -> usize {
        self.place_at(self.cells.len().saturating_sub(1), columns).0 + 1
    }

    /// Where its cell `at` stands on a terminal of `columns` that wraps it.
    pub fn place_at(&self, at: usize, columns: usize) -> (usize, usize) {
        let columns = columns.max(1);
        if self.cells.len() <= columns {
            return if at < columns { (0, at) } else { (at / columns, at % columns) };
        }
        let (mut row, mut col) = (0, 0);
        for index in 0..at {
            // A wide glyph does not stand on the edge.
            let wide = self.cells.get(index + 1).is_some_and(|c| c.glyph == Glyph::Tail);
            if col == columns || (wide && col + 1 == columns) {
                (row, col) = (row + 1, 0);
            }
            col += 1;
        }
        if col == columns { (row + 1, 0) } else { (row, col) }
    }

    /// The text without its styles.
    pub fn text(&self) -> String {
        let mut out = String::with_capacity(self.cells.len());
        self.cells.iter().for_each(|c| write_glyph(&c.glyph, &mut out));
        out
    }
}

pub fn write_glyph(glyph: &Glyph, out: &mut String) {
    match glyph {
        Glyph::Char(ch) => out.push(*ch),
        Glyph::Cluster(text) => out.push_str(text),
        Glyph::Tail => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styled_text_becomes_cells() {
        let row = Row::parse("\x1b[1;38;2;1;2;3mab\x1b[0m 日e\u{301}\x1b[4m  \x1b[0m   ", 40);
        assert_eq!(row.text(), "ab 日e\u{301}  ");
        assert_eq!(row.width(), 8);
        assert_eq!(row.cells[1].style, Style { fg: Color::Rgb(1, 2, 3), bg: Color::Default, attributes: 1 });
        assert_eq!(row.cells[4].glyph, Glyph::Tail);
        // Cut at the edge, a wide glyph whole.
        for (columns, text) in [(6, "ab 日…"), (5, "ab …"), (4, "ab …"), (1, "…")] {
            let row = Row::parse("ab 日本語", columns);
            assert_eq!((row.text().as_str(), row.width() <= columns), (text, true), "{columns}");
        }
    }

    #[test]
    fn a_style_change_says_no_more_than_it_must() {
        let style = |sgr: &str| {
            let mut s = Style::default();
            s.apply(sgr);
            s
        };
        for (from, to, sent) in [
            ("", "1;31", "\x1b[1;31m"),
            ("1;31", "31", "\x1b[0;31m"),
            ("1;2;4", "2;4", "\x1b[22;2m"),
            ("38;5;200", "38;5;201", "\x1b[38;5;201m"),
            ("41;32", "32", "\x1b[49m"),
            ("7;95", "0", "\x1b[0m"),
            ("94;104", "94;104", ""),
        ] {
            let mut out = String::new();
            style(to).write_from(style(from), &mut out);
            assert_eq!(out, sent, "{from} to {to}");
        }
    }
}
