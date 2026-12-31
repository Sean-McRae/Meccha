//! Markdown as [`Block`]s, also while it is still being written: for a reply
//! that is spoken as it comes, and for a terminal, where no page stands
//! between the text and the voice.

use super::{Block, Kind, Row, Run};

/// The blocks of `text`. The last one may still go on: [`closed`] says how
/// many are finished.
pub fn blocks(text: &str) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    // The paragraph or list item that is open.
    let mut open: Option<(Kind, String)> = None;
    let mut fence: Option<(char, usize, String, String)> = None;
    let mut table: Vec<&str> = Vec::new();
    let mut lines = text.lines().peekable();
    let flush = |open: &mut Option<(Kind, String)>, out: &mut Vec<Block>| {
        if let Some((kind, text)) = open.take() {
            out.push(Block { kind, runs: inline(&text), ..Block::default() });
        }
    };
    while let Some(line) = lines.next() {
        let bare = line.trim();
        if let Some((sign, count, language, code)) = &mut fence {
            let closes = bare.chars().all(|c| c == *sign) && bare.chars().count() >= *count;
            if !closes {
                code.push_str(line);
                code.push('\n');
                continue;
            }
            out.push(code_block(language, code));
            fence = None;
            continue;
        }
        if table.is_empty() && is_row(bare) && lines.peek().is_some_and(|next| is_rule(next)) || !table.is_empty() && is_row(bare) {
            flush(&mut open, &mut out);
            table.push(bare);
            continue;
        }
        if !table.is_empty() {
            out.extend(rows(&std::mem::take(&mut table)));
        }
        if let Some(sign) = bare.chars().next().filter(|c| "`~".contains(*c)) {
            let count = bare.chars().take_while(|c| *c == sign).count();
            let name = bare[count..].trim();
            if count >= 3 && !name.contains('`') {
                flush(&mut open, &mut out);
                fence = Some((sign, count, name.split_whitespace().next().unwrap_or("").to_string(), String::new()));
                continue;
            }
        }
        let line = bare.trim_start_matches(['>', ' ']);
        if line.is_empty() || bare.chars().all(|c| "-*_=".contains(c)) && bare.len() >= 3 {
            flush(&mut open, &mut out);
        } else if let Some(heading) = line.strip_prefix('#').map(|l| l.trim_start_matches('#')).filter(|l| l.starts_with(' ')) {
            flush(&mut open, &mut out);
            out.push(Block { kind: Kind::Heading, runs: inline(heading.trim().trim_end_matches('#').trim_end()), ..Block::default() });
        } else if let Some(item) = item(line) {
            flush(&mut open, &mut out);
            open = Some((Kind::Item, item.to_string()));
        } else {
            match &mut open {
                Some((_, text)) => {
                    text.push(' ');
                    text.push_str(line);
                }
                None => open = Some((Kind::Text, line.to_string())),
            }
        }
    }
    if !table.is_empty() {
        out.extend(rows(&table));
    }
    if let Some((_, _, language, code)) = fence {
        out.push(code_block(&language, &code));
    }
    flush(&mut open, &mut out);
    out
}

/// How many blocks of a text that is still being written are finished: what
/// comes changes nothing of them. A table is finished as a whole.
pub fn closed(text: &str, blocks: &[Block]) -> usize {
    let whole = text.ends_with("\n\n") && !in_fence(text);
    match blocks.last() {
        None => 0,
        Some(_) if whole => blocks.len(),
        Some(last) if last.kind == Kind::Row => blocks.len() - last.row.as_ref().map_or(1, |row| row.at + 1),
        Some(_) => blocks.len() - 1,
    }
}

fn in_fence(text: &str) -> bool {
    text.lines().filter(|l| l.trim_start().starts_with("```") || l.trim_start().starts_with("~~~")).count() % 2 == 1
}

fn code_block(language: &str, code: &str) -> Block {
    Block { kind: Kind::Code, runs: vec![Run { text: code.trim_end_matches('\n').to_string(), code: true, cell: 0 }], code: language.to_string(), row: None }
}

/// What stands after the mark of a list item.
fn item(line: &str) -> Option<&str> {
    let after = ["- ", "* ", "+ ", "• "].iter().find_map(|mark| line.strip_prefix(mark)).or_else(|| {
        let digits = line.chars().take_while(char::is_ascii_digit).count();
        (1..=9).contains(&digits).then(|| line[digits..].strip_prefix(". ").or_else(|| line[digits..].strip_prefix(") "))).flatten()
    })?;
    let after = after.trim_start();
    Some(["[ ] ", "[x] ", "[X] "].iter().find_map(|mark| after.strip_prefix(mark)).unwrap_or(after))
}

fn is_row(line: &str) -> bool {
    line.contains('|') && line.len() > 1
}

/// `| --- | :-: |`
fn is_rule(line: &str) -> bool {
    let line = line.trim();
    line.contains('-') && line.contains('|') && line.chars().all(|c| "|-: ".contains(c))
}

fn cells(line: &str) -> Vec<String> {
    let line = line.trim().trim_start_matches('|');
    let line = line.strip_suffix('|').unwrap_or(line);
    let (mut out, mut cell, mut code, mut before) = (Vec::new(), String::new(), false, ' ');
    for c in line.chars() {
        match c {
            '|' if before == '\\' => {
                cell.pop();
                cell.push('|');
            }
            '|' if !code => out.push(std::mem::take(&mut cell)),
            _ => {
                code ^= c == '`';
                cell.push(c);
            }
        }
        before = c;
    }
    out.push(cell);
    out.into_iter().map(|cell| cell.trim().to_string()).collect()
}

fn rows(lines: &[&str]) -> Vec<Block> {
    let plain = |cell: &String| inline(cell).into_iter().map(|run| run.text).collect::<String>();
    let heads: Vec<String> = lines.first().map(|line| cells(line).iter().map(plain).collect()).unwrap_or_default();
    let body: Vec<&&str> = lines.iter().skip(1).filter(|line| !is_rule(line)).collect();
    let of = body.len();
    let row = |(at, line): (usize, &&&str)| Block {
        kind: Kind::Row,
        runs: cells(line).iter().enumerate().flat_map(|(cell, text)| inline(text).into_iter().map(move |run| Run { cell, ..run })).collect(),
        code: String::new(),
        row: Some(Row { heads: heads.clone(), at, of }),
    };
    body.iter().enumerate().map(row).collect()
}

/// The words of a line without their marks: names in code apart, of a link
/// its words, of a picture what stands for it.
fn inline(text: &str) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    let mut add = |text: &str, code: bool| match out.last_mut().filter(|last| last.code == code) {
        Some(last) => last.text.push_str(text),
        None if !text.is_empty() => out.push(Run { text: text.to_string(), code, cell: 0 }),
        None => {}
    };
    let mut rest = text;
    let mut before = ' ';
    while let Some(c) = rest.chars().next() {
        let tail = &rest[c.len_utf8()..];
        let next = tail.chars().next().unwrap_or(' ');
        match c {
            '\\' if next.is_ascii_punctuation() => {
                add(&tail[..1], false);
                rest = &tail[1..];
            }
            '`' => {
                let ticks = rest.chars().take_while(|c| *c == '`').count();
                let body = &rest[ticks..];
                match body.find(&rest[..ticks]) {
                    Some(end) => {
                        add(body[..end].trim(), true);
                        rest = &body[end + ticks..];
                    }
                    None => rest = body,
                }
            }
            '!' if next == '[' => rest = tail,
            '[' => match link(rest) {
                Some((words, after)) => {
                    for run in inline(words) {
                        add(&run.text, run.code);
                    }
                    rest = after;
                }
                None => {
                    add("[", false);
                    rest = tail;
                }
            },
            '<' => match tail.find('>').map(|end| (&tail[..end], &tail[end + 1..])) {
                Some((address, after)) if address.contains("://") || address.contains('@') => {
                    add(address, false);
                    rest = after;
                }
                Some((tag, after)) if tag.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/') => rest = after,
                _ => {
                    add("<", false);
                    rest = tail;
                }
            },
            // Emphasis, not a product and not a name with a line in it.
            '*' | '~' if c == '~' && next != '~' && before != '~' || c == '*' && (before == ' ' && next == ' ' || before.is_ascii_digit() && next.is_ascii_digit()) => {
                add(&rest[..1], false);
                rest = tail;
            }
            '*' | '~' => rest = tail,
            '_' if !(before.is_alphanumeric() && next.is_alphanumeric()) => rest = tail,
            _ => {
                add(&rest[..c.len_utf8()], false);
                rest = tail;
            }
        }
        before = c;
    }
    out
}

/// `[words](address)` or `[words][name]` at the start: the words, and what
/// comes after it.
fn link(text: &str) -> Option<(&str, &str)> {
    let mut depth = 0;
    let close = text.char_indices().find_map(|(at, c)| {
        depth += i32::from(c == '[') - i32::from(c == ']');
        (depth == 0).then_some(at)
    })?;
    let after = &text[close + 1..];
    let end = match after.chars().next()? {
        '(' => after.find(')')?,
        '[' => after.find(']')?,
        _ => return None,
    };
    Some((&text[1..close], &after[end + 1..]))
}

/// A reply that is spoken while it is written: gives each sentence once, as
/// soon as nothing can change it any more.
#[derive(Default)]
pub struct Reading {
    text: String,
    /// Blocks said to their end, and sentences said of the one after them.
    said: (usize, usize),
    language: Option<&'static str>,
}

impl Reading {
    /// More of the text came.
    pub fn more(&mut self, text: &str) -> Vec<super::Sentence> {
        self.text.push_str(text);
        self.new(false)
    }

    /// The text is whole: what is left of it. The next one begins anew.
    pub fn end(&mut self) -> Vec<super::Sentence> {
        let left = self.new(true);
        *self = Reading { language: self.language, ..Reading::default() };
        left
    }

    fn new(&mut self, whole: bool) -> Vec<super::Sentence> {
        let blocks = blocks(&self.text);
        let done = if whole { blocks.len() } else { closed(&self.text, &blocks) };
        // Too short to tell, it is in the language of what came before.
        let all: String = blocks.iter().flat_map(|b| &b.runs).filter(|r| !r.code).map(|r| r.text.as_str()).collect::<Vec<_>>().join(" ");
        self.language = super::detect(&all).or(self.language);
        let mut out = Vec::new();
        for at in self.said.0..blocks.len() {
            let mut sentences = super::sentences(&blocks[at..=at], self.language, false);
            if at >= done {
                // The last one may go on. Of code and of tables nothing is
                // said before their end.
                sentences.pop();
                if !matches!(blocks[at].kind, Kind::Text | Kind::Item) {
                    break;
                }
            }
            let before = if at == self.said.0 { self.said.1 } else { 0 };
            let count = sentences.len();
            out.extend(sentences.into_iter().skip(before).map(|s| super::Sentence { block: at, ..s }));
            if at >= done {
                self.said = (at, count.max(before));
                return out;
            }
            self.said = (at + 1, 0);
        }
        out
    }
}
