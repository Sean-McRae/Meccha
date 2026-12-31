//! Reading aloud: what is said of a text that was written to be seen.
//!
//! A text comes as [`Block`]s, as a page or a terminal shows it, and leaves
//! as [`Sentence`]s: which part of which block, and the words for it. A
//! person reading to somebody says "app dot R S" for `src/app.rs`, the name
//! of a link and not its address, and of forty lines of code only that they
//! are there; so does this. Where the words come from a voice is not its
//! matter: the same sentences go to Meccha's own and to the system's.

mod language;
pub mod markdown;
mod words;

use serde::{Deserialize, Serialize};

pub use language::{detect, LANGUAGES};

/// One paragraph, heading, list item, table row or piece of code.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Block {
    pub kind: Kind,
    /// What it shows, in order. For a row, one run or more for each cell.
    pub runs: Vec<Run>,
    /// The language of a piece of code, as it is written after the fence.
    pub code: String,
    /// For a row of a table.
    pub row: Option<Row>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Text,
    Heading,
    Item,
    Row,
    Code,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Run {
    pub text: String,
    /// Shown as code: names and commands, not prose.
    pub code: bool,
    /// The cell of the row it stands in.
    pub cell: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Row {
    /// What stands above each column.
    pub heads: Vec<String>,
    /// Which row of the table this is, from 0, and how many it has.
    pub at: usize,
    pub of: usize,
}

/// What is said in one breath, and what is marked meanwhile.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Sentence {
    pub block: usize,
    /// The part of the block's text, counted as JavaScript counts (UTF-16).
    pub from: usize,
    pub to: usize,
    pub say: String,
    /// One of [`LANGUAGES`].
    pub language: &'static str,
}

/// A table with more rows is named, not read out.
const ROWS: usize = 8;
/// One line of code up to this long is said: it is a command or a name.
const SHORT: usize = 80;
/// A voice takes no more at once.
const LONGEST: usize = 300;

/// What is said of these blocks. `language` is what they are written in,
/// `None` finds out, block by block. With `chosen` the person has marked just
/// this part: then code and long tables are read as well.
pub fn sentences(blocks: &[Block], language: Option<&str>, chosen: bool) -> Vec<Sentence> {
    let known = language.and_then(language::known);
    let prose = |b: &Block| b.runs.iter().filter(|r| !r.code).map(|r| r.text.as_str()).collect::<Vec<_>>().join(" ");
    let whole = || detect(&blocks.iter().filter(|b| b.kind != Kind::Code).map(prose).collect::<Vec<_>>().join("\n"));
    let most = known.or_else(whole).unwrap_or("en");
    let mut out = Vec::new();
    for (at, block) in blocks.iter().enumerate() {
        let text: String = block.runs.iter().map(|r| r.text.as_str()).collect();
        let language = known.or_else(|| detect(&prose(block))).unwrap_or(most);
        let phrases = language::phrases(language);
        let end = text.encode_utf16().count();
        let mut whole = |say: String| out.push(Sentence { block: at, from: 0, to: end, say, language });
        match (block.kind, &block.row) {
            (Kind::Code, _) => {
                let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
                if lines.len() == 1 && lines[0].trim().chars().count() <= SHORT {
                    whole(words::code(lines[0], phrases.dot));
                } else if chosen {
                    let mut from = 0;
                    for line in text.split_inclusive('\n') {
                        let to = from + line.encode_utf16().count();
                        out.push(Sentence { block: at, from, to, say: words::code(line, phrases.dot), language });
                        from = to;
                    }
                } else if !lines.is_empty() {
                    whole(phrases.code(language::code(&block.code), lines.len()));
                }
            }
            (Kind::Row, Some(row)) if row.of > ROWS && !chosen => {
                if row.at == 0 {
                    whole(phrases.table(row.of));
                }
            }
            (Kind::Row, Some(row)) => {
                let mut cells: Vec<String> = Vec::new();
                for run in &block.runs {
                    if cells.len() <= run.cell {
                        cells.resize(run.cell + 1, String::new());
                    }
                    cells[run.cell].push_str(&said(run, phrases.dot));
                }
                let cells = cells.iter().enumerate().filter(|(_, c)| speakable(c)).map(|(n, cell)| match row.heads.get(n) {
                    // The first column names the row by itself.
                    Some(head) if n > 0 && speakable(head) => format!("{}: {}", words::prose(head, phrases.dot).trim(), cell.trim()),
                    _ => cell.trim().to_string(),
                });
                whole(cells.collect::<Vec<_>>().join(", ") + ".");
            }
            _ => {
                for (from, to) in cut(block, &text, language) {
                    let mut say = tidy(&part(block, from, to).iter().map(|r| said(r, phrases.dot)).collect::<String>());
                    // Without a full stop a voice runs on into what comes next.
                    if say.ends_with(|c: char| c.is_alphanumeric() || c == ')') && !language::unspaced(language) {
                        say.push('.');
                    }
                    let units = |upto: usize| text[..upto].encode_utf16().count();
                    out.push(Sentence { block: at, from: units(from), to: units(to), say, language });
                }
            }
        }
    }
    out.retain(|s| speakable(&s.say));
    out
}

fn said(run: &Run, dot: &str) -> String {
    if run.code {
        words::code(&run.text, dot)
    } else {
        words::prose(&run.text, dot)
    }
}

/// One space between the words, and none before a comma left alone.
fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !out.is_empty() && !word.chars().all(|c| ",.;:!?".contains(c)) {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

fn speakable(text: &str) -> bool {
    text.chars().any(char::is_alphanumeric)
}

/// The runs between two places of the block's text.
fn part(block: &Block, from: usize, to: usize) -> Vec<Run> {
    let mut start = 0;
    let mut out = Vec::new();
    for run in &block.runs {
        let end = start + run.text.len();
        if end > from && start < to {
            let text = run.text[from.saturating_sub(start)..(to - start).min(run.text.len())].to_string();
            out.push(Run { text, ..run.clone() });
        }
        start = end;
    }
    out
}

/// Where the sentences of a block begin and end, in bytes, without the space
/// around them.
fn cut(block: &Block, text: &str, language: &str) -> Vec<(usize, usize)> {
    let mut code = Vec::new();
    let mut start = 0;
    for run in &block.runs {
        if run.code {
            code.push(start..start + run.text.len());
        }
        start += run.text.len();
    }
    let mut out = Vec::new();
    let mut from = 0;
    let mut add = |from: usize, to: usize| {
        let part = &text[from..to];
        let (left, right) = (part.len() - part.trim_start().len(), part.trim_end().len());
        if left < right {
            shorter(text, from + left, from + right, &mut out);
        }
    };
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if code.iter().any(|r| r.contains(&at)) {
            continue;
        }
        let mut end = at + c.len_utf8();
        if !"\n.!?…。！？؟".contains(c) && !(c == ';' && language == "el") {
            continue;
        }
        // "...", "?!" and the quote or bracket that closes belong to it.
        while let Some((next, sign)) = chars.peek().copied().filter(|(_, next)| c != '\n' && ".!?…。！？\"'”’»)]」』".contains(*next)) {
            end = next + sign.len_utf8();
            chars.next();
        }
        let rest = &text[end..];
        let spaced = rest.is_empty() || rest.starts_with(char::is_whitespace) || c == '\n' || !c.is_ascii() && c != '…';
        // "Yes!" he said.
        let on = c != '\n' && rest.trim_start().starts_with(char::is_lowercase);
        if !spaced || on || c == '.' && goes_on(&text[from..at], rest, language) {
            continue;
        }
        add(from, end);
        from = end;
    }
    add(from, text.len());
    out
}

/// Whether the full stop after `before` is part of a word: "e.g.", "Dr.",
/// "3. Mai".
fn goes_on(before: &str, rest: &str, language: &str) -> bool {
    let word = before.rsplit(|c: char| c.is_whitespace() || "([\"“„«".contains(c)).next().unwrap_or("");
    if rest.trim().is_empty() {
        return false;
    }
    let number = !word.is_empty() && word.chars().all(|c| c.is_ascii_digit());
    if number {
        // A number at the start counts; elsewhere it is a day in some languages.
        return word.len() == before.trim_start().len() || word.len() <= 2 && ["de", "pl"].contains(&language);
    }
    let letters = word.chars().filter(|c| c.is_alphabetic()).count();
    // One letter, or letters with stops between: "z. B.", "e.g.", "J. Smith".
    let initial = letters == 1 || letters > 1 && word.contains('.') && word.split('.').all(|p| p.chars().count() <= 2);
    initial && !(word == "I" && language == "en") || language::shortened(word)
}

/// Splits what is too long for one breath where it hurts least.
fn shorter(text: &str, mut from: usize, to: usize, out: &mut Vec<(usize, usize)>) {
    while text[from..to].chars().count() > LONGEST {
        let limit = text[from..to].char_indices().nth(LONGEST).map_or(to, |(n, _)| from + n);
        let part = &text[from..limit];
        let after = |c: char, n: usize| n + c.len_utf8();
        let best = part.char_indices().rfind(|(n, c)| ",;:，、；：،".contains(*c) && *n > part.len() / 3);
        let end = from + best.or_else(|| part.char_indices().rfind(|(_, c)| c.is_whitespace())).map_or(part.len(), |(n, c)| after(c, n));
        let end = end.max(from + part.chars().next().map_or(1, char::len_utf8));
        out.push((from, from + text[from..end].trim_end().len()));
        from = end + (text[end..to].len() - text[end..to].trim_start().len());
    }
    if from < to {
        out.push((from, to));
    }
}

#[cfg(test)]
mod tests;
