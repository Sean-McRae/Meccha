//! What the agent states about the world that nothing in the session says.
//!
//! A version, a price, a rule, a year, a run of names: whoever writes one
//! has read it, was told it, worked it out, or remembers it. The first three
//! can be seen in the session, so what is left is remembered, and that is a
//! guess that feels like knowledge. Found here are candidates, not mistakes:
//! whether one matters is the agent's to judge.
//!
//! - Backed is what was read, said or put out before, what rounds something
//!   seen, and what follows from two numbers that were seen.
//! - A sentence that speaks of what stands in the person's files is about
//!   those, not about the world.
//! - It errs towards silence: held against 698 recorded sessions, 62 of the
//!   68 it named were claims about the world, and 96 in 100 sessions had
//!   none. The rules were fitted to those same sessions, so take it for the
//!   best case.

use crate::provider::{Block, Message};
use chrono::Datelike;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A version a program is told to load.
    Pin,
    Version,
    /// A law, a standard, a paragraph.
    Rule,
    /// A price, a measure, a count.
    Figure,
    Year,
    Name,
    /// How or when somebody is reached: a number, an address, an hour. One
    /// that nobody gave leads to a stranger or to a closed door.
    Contact,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Claim {
    pub kind: Kind,
    pub said: String,
    /// The sentence or the piece of code it stands in.
    pub line: String,
    /// The file or call it was written into; empty for what was said.
    pub place: String,
}

const NUM: &str = r"\d+(?:[.,'\x{202f} ]\d{3})*(?:[.,]\d+)?";
const UNIT: &str = r"(?:%|°\s?[CF]\b|m²|(?:percent|km/h|mph|km|cm|mm|nm|met(?:er|re)s?|m|ft|feet|inch(?:es)?|miles?|kg|mg|grams?|g|lbs?|pounds|tons?|tonnes?|lit(?:er|re)s?|ml|kWh|kW|MW|W|volts?|V|GHz|MHz|Hz|GB|MB|TB|million|billion|people|inhabitants|days?|weeks?|months?|years?|hours?)\b)";
/// Numbers that everybody reckons with.
const KNOWN: [f64; 11] = [7.0, 10.0, 12.0, 24.0, 30.0, 52.0, 60.0, 100.0, 365.0, 1000.0, 3600.0];
/// From the web: what these brought is not the person's.
const WEB: &[&str] = &["WebSearch", "WebFetch", "Browser", "LookUp", "DepSource"];
/// How many of the last numbers a new one may have been worked out from.
const RECENT: usize = 400;
/// How many of the last columns of numbers, and how many rows of one, a total
/// may have been added up from.
const COLUMNS: usize = 60;
const ROWS: usize = 400;
/// Longer than this an answer is no quick word any more.
const SHORT: usize = 1_500;

macro_rules! re {
    ($pattern:expr) => {{
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| Regex::new($pattern).expect("a valid pattern"))
    }};
}

const STOP: &[&str] = &[
    "about", "after", "again", "also", "another", "because", "been", "before", "being", "between", "both", "could", "does", "done", "each", "even", "every", "first", "from", "have", "here", "into", "itself", "just", "last", "least", "less", "like", "made", "make", "many", "more", "most", "much", "must", "need", "never", "next", "none", "only", "other", "over", "same", "should", "since", "some", "such", "than", "that", "their", "them", "then", "there", "these", "they", "this", "those", "through", "under", "until", "very", "want", "were", "what", "when", "where", "which", "while", "will", "with", "without", "would", "your", "yours", "above", "below", "using", "used", "takes", "take", "gives", "give", "shows", "show",
];

fn words(text: &str) -> Vec<String> {
    re!(r"\p{L}{4,}").find_iter(&text.to_lowercase()).map(|m| m.as_str().to_string()).filter(|w| !STOP.contains(&w.as_str())).collect()
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A number as it is meant: 1,364.25 and 1.364,25 are the same.
fn value(text: &str) -> f64 {
    let text: String = text.chars().filter(|c| !matches!(c, '\'' | '\u{202f}' | '\u{a0}' | ' ')).collect();
    let plain = if re!(r"^\d{1,3}(?:[.,]\d{3})+$").is_match(&text) {
        text.replace(['.', ','], "")
    } else {
        match text.rfind(['.', ',']) {
            Some(at) => format!("{}.{}", text[..at].replace(['.', ','], ""), &text[at + 1..]),
            None => text,
        }
    };
    plain.parse().unwrap_or(-1.0)
}

/// Every number in a text, also those that one with dots is made of.
fn numbers(text: &str) -> Vec<f64> {
    let mut out = Vec::new();
    for found in re!(r"\d+(?:[.,'\x{202f}\x{a0} ]\d{3})*(?:[.,]\d+)?").find_iter(text) {
        let whole = found.as_str();
        out.push(value(whole));
        // `16,951.75` in a table may be 16 and 951.75.
        out.extend(whole.match_indices(|c: char| !c.is_ascii_digit()).map(|(at, sign)| value(&whole[at + sign.len()..])));
        out.extend(found.as_str().split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty()).filter_map(|p| p.parse::<f64>().ok()));
    }
    // Beside a comma that parts two fields: `02,1051.75`.
    out.extend(re!(r"\d+\.\d+").find_iter(text).filter_map(|m| m.as_str().parse::<f64>().ok()));
    out.retain(|n| *n >= 0.0 && n.is_finite());
    out
}

/// The columns of numbers in a text: three rows or more, one after the
/// other, with as many numbers in each. A point or a comma may be the sign of
/// the decimals.
fn columns(text: &str) -> Vec<Vec<f64>> {
    let mut out = Vec::new();
    for number in [re!(r"\d+(?:\.\d+)?"), re!(r"\d+(?:,\d+)?")] {
        let rows: Vec<Vec<f64>> = text.lines().map(|l| number.find_iter(l).filter_map(|m| m.as_str().replace(',', ".").parse().ok()).collect()).collect();
        for block in rows.chunk_by(|a, b| a.len() == b.len()).filter(|b| b.len() > 2) {
            out.extend((0..block[0].len()).map(|at| block.iter().take(ROWS).map(|row| row[at]).collect::<Vec<f64>>()));
        }
    }
    out
}

fn counted(text: &str) -> usize {
    re!(NUM).find_iter(text).count()
}

/// In hundredths, so that two ways to one number meet.
fn cents(n: f64) -> i64 {
    (n * 100.0).round() as i64
}

/// The sentence around `start..end`.
fn sentence(text: &str, start: usize, end: usize) -> &str {
    const ENDS: [&str; 5] = [". ", "\n", "? ", "! ", "; "];
    let from = ENDS.iter().filter_map(|e| text[..start].rfind(e).map(|at| at + 1)).max().unwrap_or(0);
    let to = ENDS.iter().filter_map(|e| text[end..].find(e).map(|at| end + at + 1)).min().unwrap_or(text.len());
    &text[from..to]
}

/// What a reader of a file sees of it; nothing for a program.
fn visible(name: &str, text: &str) -> String {
    match name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).as_deref() {
        Some("txt" | "md" | "rst" | "tex" | "eml") => text.to_string(),
        Some("html" | "htm" | "svg") => {
            let bare = re!(r"(?is)<script\b.*?</script>|<style\b.*?</style>").replace_all(text, " ");
            re!(r"<[^>]+>").replace_all(&bare, " ").replace("&nbsp;", " ").replace("&euro;", "€").replace("&amp;", "&")
        }
        _ => String::new(),
    }
}

/// 0123456: the columns of a drawing, counted from nought.
fn counts_up(digits: &str) -> bool {
    digits.starts_with("0123456")
}

/// Telephone numbers, mail addresses and streets with a number.
fn contacts(text: &str) -> Vec<(usize, usize, &str)> {
    let after = |end: usize| text[end..].chars().next();
    let free = |start: usize| !text[..start].chars().next_back().is_some_and(|c| c.is_alphanumeric() || ".,/#_=-".contains(c));
    let mut out = each(re!(r"(?:\+\d{1,3}|\(?0\d|\(\d{3}\)|\d{3}[-.]\d{3}[-.])[\d ()/.\x{2011}–-]{3,18}\d"), text, |start, end| {
        let said = &text[start..end];
        free(start) && (8..=15).contains(&digits(said).len()) && !counts_up(&digits(said)) && !re!(r"^\d\d?[./]\d\d?[./]\d{4}|^0\d*\.\d+$").is_match(said) && !after(end).is_some_and(|c| c.is_alphanumeric() || c == '_') && !re!(r"^[.,-]\d").is_match(&text[end..])
    });
    // Where it is an example it says so, and that a reader sees.
    out.extend(each(re!(r"[\w.+-]+@[\w-]+(?:\.[\w-]+)*\.\p{L}{2,}\b"), text, |start, end| {
        let host = text[start..end].rsplit('@').next().unwrap_or("").to_lowercase();
        !matches!(after(end), Some(':' | '/')) && !re!(r"(?:^|\.)example\.\w+$|\.(?:example|test|invalid|local|png|jpe?g|svg|css|js)$").is_match(&host)
    }));
    let street = re!(r"\d{1,4}[a-z]?,? (?:\p{Lu}[\p{L}'’.]+ ){1,3}(?:Street|St|Road|Rd|Avenue|Ave|Lane|Drive|Square|Court|Boulevard|Blvd|Terrace|Close|Crescent)\b|\p{Lu}[\p{L}-]+(?:straße|strasse|str\.|weg|platz|allee|gasse|gata|straat) \d{1,4}[a-z]?\b|\b(?:[Rr]ue|[Vv]ia|[Cc]alle|[Pp]iazza|[Pp]laza) (?:\p{L}+ ){0,2}\p{Lu}\p{L}+,? \d{1,4}\b|\b\d{1,4},? (?:rue|avenue|boulevard|place) (?:\p{L}+[ '’]){0,3}\p{Lu}\p{L}+");
    out.extend(each(street, text, |start, _| free(start)));
    out
}

fn digits(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).collect()
}

/// What is said, without code.
fn prose(text: &str) -> String {
    re!(r"(?s)```.*?(?:```|$)").replace_all(&re!(r"`[^`\n]*`").replace_all(text, " "), " ").into_owned()
}

/// Capitalised words that do not begin a sentence.
fn capitals(text: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    for line in text.lines() {
        let mut starts = true;
        for word in line.split_whitespace() {
            let bare = word.trim_matches(|c: char| !c.is_alphanumeric());
            if !starts && re!(r"^\p{Lu}\p{Ll}{2,}$").is_match(bare) {
                out.insert(bare.to_string());
            }
            starts = word.ends_with(['.', '!', '?']);
        }
    }
    out
}

/// A language that writes every noun with a capital, or a headline: there a
/// capital names nothing.
fn all_nouns(text: &str) -> bool {
    let words: Vec<&str> = text.split_whitespace().collect();
    let inner: Vec<&str> = words.windows(2).filter(|w| w[0].ends_with(|c: char| c.is_lowercase() || c == ',') && w[1].chars().next().is_some_and(char::is_alphabetic) && w[1].chars().nth(1).is_some()).map(|w| w[1]).collect();
    let up = inner.iter().filter(|w| w.starts_with(char::is_uppercase)).count();
    up >= 4 && up * 7 > inner.len() * 2
}

/// Each place where `re` matches and `fits`; one that does not is tried
/// again from its next letter.
fn each<'t>(re: &Regex, text: &'t str, fits: impl Fn(usize, usize) -> bool) -> Vec<(usize, usize, &'t str)> {
    let (mut out, mut at) = (Vec::new(), 0);
    while let Some(found) = (at <= text.len()).then(|| re.find_at(text, at)).flatten() {
        if fits(found.start(), found.end()) {
            out.push((found.start(), found.end(), found.as_str()));
            at = found.end().max(found.start() + 1);
        } else {
            at = found.start() + text[found.start()..].chars().next().map_or(1, char::len_utf8);
        }
        while at < text.len() && !text.is_char_boundary(at) {
            at += 1;
        }
    }
    out
}

/// Pairs of names in a text, as `Marie Curie` and `Bay of Fundy`.
fn names(text: &str) -> Vec<(usize, usize, &str)> {
    let name = re!(r"(?:\p{Lu}\p{Ll}{2,}|\p{Lu}\.)(?:['’]s)?(?: (?:of|de|la|van|von|du|the|and) | )\p{Lu}[\w'’-]+(?: \p{Lu}[\w'’-]+)*");
    each(name, text, |start, _| {
        let mut before = text[..start].chars().rev();
        let last = before.next();
        let second = before.next();
        !matches!(last, None | Some('\n' | '*')) && !last.is_some_and(|c| c.is_alphanumeric() || c == '_') && !(last == Some(' ') && matches!(second, None | Some('.' | '!' | '?' | ':' | '*' | '#' | '|' | '-' | '•' | '\n')))
    })
}

/// What the session has shown so far, and nothing of it but words and
/// numbers: it does not grow with the length of the talk.
#[derive(Default)]
pub struct Seen {
    words: HashSet<String>,
    /// As bits: for what is not negative their order is that of the numbers.
    numbers: BTreeSet<u64>,
    recent: VecDeque<f64>,
    columns: VecDeque<Vec<f64>>,
    /// The digits of what may be a telephone number, and mail addresses.
    rows: HashSet<String>,
    mails: HashSet<String>,
    /// Words and names of the person's files and of what ran here.
    theirs: HashSet<String>,
    their_names: HashSet<String>,
    /// Words and numbers of what was opened on the web.
    opened: HashSet<String>,
    opened_numbers: HashSet<u64>,
    /// A picture was seen since the person last wrote: numbers may stand in it.
    picture: bool,
    /// Calls since then.
    steps: usize,
    calls: HashMap<String, String>,
}

impl Seen {
    fn read(&mut self, text: &str) {
        let lower = text.to_lowercase();
        for word in re!(r"[\p{L}\p{N}][\w.+-]*[\p{L}\p{N}]|[\p{L}\p{N}]").find_iter(&lower) {
            let word = word.as_str();
            if self.words.contains(word) {
                continue;
            }
            self.words.insert(word.to_string());
            if word.contains(['-', '.']) {
                self.words.extend(word.split(['-', '.']).filter(|p| p.chars().count() > 2).map(str::to_string));
            }
        }
        self.rows.extend(re!(r"\d(?:[ ()/.\x{2011}–-]{0,2}\d){7,60}").find_iter(text).map(|m| digits(m.as_str())));
        self.mails.extend(re!(r"[\w.+-]+@[\w-]+(?:\.[\w-]+)+").find_iter(&lower).map(|m| m.as_str().trim_end_matches('.').to_string()));
        self.columns.extend(columns(text));
        self.columns.drain(..self.columns.len().saturating_sub(COLUMNS));
        for n in numbers(text) {
            if self.numbers.insert(n.to_bits()) {
                self.recent.push_back(n);
                if self.recent.len() > RECENT {
                    self.recent.pop_front();
                }
            }
        }
    }

    /// The total or the average of rows that stand one after the other.
    fn adds_up(&self, n: f64) -> bool {
        self.columns.iter().any(|column| {
            (0..column.len()).any(|from| {
                let mut sum = 0.0;
                column[from..].iter().enumerate().any(|(i, x)| {
                    sum += x;
                    i > 1 && (cents(sum) == cents(n) || cents(sum / (i + 1) as f64) == cents(n))
                })
            })
        })
    }

    fn open(&mut self, text: &str) {
        self.opened.extend(words_and_names(text));
        self.opened_numbers.extend(numbers(text).into_iter().map(f64::to_bits));
    }

    /// Whether what was opened by now says it: looked up since it was written.
    pub fn is_settled(&self, claim: &Claim) -> bool {
        let of = numbers(&claim.said);
        if of.is_empty() {
            return words_and_names(&claim.said).iter().all(|w| self.opened.contains(w));
        }
        of.iter().all(|n| self.opened_numbers.contains(&n.to_bits()))
    }

    pub fn knows(&self, word: &str) -> bool {
        self.words.contains(&word.to_lowercase())
    }

    /// Whether something opened on the web spoke of it.
    pub fn was_opened(&self, word: &str) -> bool {
        self.opened.contains(&word.to_lowercase())
    }

    /// A number seen that `text` gives rounded.
    fn rounds(&self, n: f64, text: &str) -> bool {
        let after = text.rfind(['.', ',']).map(|at| text.len() - at - 1).filter(|d| (1..=2).contains(d));
        let step = match after {
            Some(digits) => 10f64.powi(-(digits as i32)),
            None => {
                let digits: String = text.chars().filter(char::is_ascii_digit).collect();
                10f64.powi((digits.len() - digits.trim_end_matches('0').len()).min(3) as i32)
            }
        };
        let (from, to) = ((n - step * 0.51).max(0.0), n + step * 0.51);
        self.numbers.range(from.to_bits()..=to.to_bits()).next().is_some()
    }

    /// Worked out from two that were seen, or that stand in the same sentence.
    fn follows(&self, n: f64, beside: &[f64]) -> bool {
        if self.adds_up(n) {
            return true;
        }
        let from: Vec<f64> = self.recent.iter().chain(&KNOWN).chain(beside).copied().filter(|x| *x > 0.0 && *x != n).collect();
        let all: HashMap<i64, f64> = from.iter().map(|x| (cents(*x), *x)).collect();
        // The two must give the number itself, as finely as it is written:
        // among many numbers, some share or other is always near a third.
        let digits = (0..2).find(|d| (n * 10f64.powi(*d)).fract().abs() < 1e-6).unwrap_or(2);
        let near = |r: f64| (r - n).abs() <= 0.51 * 10f64.powi(-digits);
        let other = |r: f64| if r > 0.0 { all.get(&cents(r)).copied().filter(|y| *y > 0.0) } else { None };
        from.iter().any(|&x| {
            other(n - x).is_some()
                || other(n + x).is_some()
                || other(x - n).is_some()
                || other(n / x).is_some_and(|y| near(x * y))
                || other(n * x).is_some_and(|y| near(y / x))
                || n > 0.0 && other(x / n).is_some_and(|y| near(x / y))
        })
    }

    fn has(&self, n: f64) -> bool {
        n < 0.0 || self.numbers.contains(&n.to_bits())
    }

    /// One more message of the session. What it states that nothing before
    /// it backs comes back; it counts as seen from then on.
    pub fn message(&mut self, message: &Message) -> Vec<Claim> {
        let mut out: Vec<Claim> = Vec::new();
        if message.role != "assistant" {
            if message.person_said().is_some_and(|said| !said.is_empty()) {
                (self.picture, self.steps) = (false, 0);
            }
            for block in &message.content {
                match block {
                    Block::Text { text } => {
                        // The clock, the free memory and the digits of a folder are nobody's
                        // figures: a sum of two of them backs anything by chance.
                        let own = ["<environment>", "<turn_context>"].iter().any(|open| text.starts_with(open));
                        let before = own.then(|| (self.recent.clone(), self.columns.clone()));
                        self.read(text);
                        if let Some(before) = before {
                            (self.recent, self.columns) = before;
                        }
                        if super::moments::from_the_web(block) {
                            self.open(text);
                        }
                    }
                    Block::Image { .. } => self.picture = true,
                    Block::ToolResult { tool_use_id, content, .. } => {
                        self.read(content);
                        let from_web = self.calls.remove(tool_use_id).is_some_and(|name| WEB.contains(&name.as_str()));
                        if from_web {
                            self.open(content);
                        } else {
                            self.theirs.extend(words(content));
                            self.their_names.extend(re!(r"\b\p{Lu}\p{Ll}{2,}\b").find_iter(content).map(|m| m.as_str().to_string()));
                        }
                    }
                    _ => {}
                }
            }
            return out;
        }
        let quick = self.steps == 0 && !message.content.iter().any(|b| matches!(b, Block::ToolUse { .. }));
        for block in &message.content {
            match block {
                Block::Text { text } => {
                    out.extend(self.unbacked(text, quick));
                    self.read(text);
                }
                Block::ToolUse { id, name, input } => {
                    self.steps += 1;
                    self.calls.insert(id.clone(), name.clone());
                    out.extend(self.written(name, input));
                    self.read(&input.to_string());
                }
                _ => {}
            }
        }
        out
    }

    /// What a call would put into a file or a command.
    fn written(&self, name: &str, input: &Value) -> Vec<Claim> {
        if matches!(name, "Browser" | "Computer") {
            return self.unbacked(&typed(input), false).into_iter().map(|c| Claim { place: name.to_string(), ..c }).collect();
        }
        if WEB.contains(&name) {
            return Vec::new();
        }
        let file = ["file_path", "path", "notebook_path"].iter().find_map(|k| input[*k].as_str()).unwrap_or("");
        let file = file.rsplit(['/', '\\']).next().unwrap_or("").to_string();
        let mut body: Vec<&str> = ["content", "new_string", "command", "new_source"].iter().filter_map(|k| input[*k].as_str()).collect();
        body.extend(input["edits"].as_array().into_iter().flatten().filter_map(|e| e["new_string"].as_str()));
        let body = body.join("\n");
        if body.is_empty() {
            return Vec::new();
        }
        let place = if file.is_empty() { name.to_string() } else { file.clone() };
        let mut out: Vec<Claim> = Vec::new();
        for found in re!(r#"(@?[\w./-]*[A-Za-z][\w.-]*)(@|==|"\s*:\s*"[\^~]?)v?(\d+\.\d+(?:\.\d+)*)"#).captures_iter(&body) {
            let (name, by, version) = (&found[1], &found[2], &found[3]);
            // In JSON any name may stand before a number, except where the
            // file lists what a program is built on.
            if by.starts_with('"') && (!matches!(file.as_str(), "package.json" | "composer.json" | "deno.json") || name == "version") {
                continue;
            }
            if self.words.contains(version) {
                continue;
            }
            let name = if name.starts_with('@') { name } else { name.rsplit('/').next().unwrap_or(name) };
            let sign = if by == "==" { "==" } else { "@" };
            let said = format!("{name}{sign}{version}");
            if !out.iter().any(|c| c.said == said) {
                out.push(Claim { kind: Kind::Pin, said, line: one_line(&found[0]), place: place.clone() });
            }
        }
        let shown = visible(&file, &body);
        let hours = if file.to_lowercase().ends_with(".html") && !self.picture { self.hours(&shown) } else { Vec::new() };
        out.extend(self.unbacked(&shown, false).into_iter().chain(hours).map(|c| Claim { place: place.clone(), ..c }));
        out
    }

    /// What `text` states that nothing seen so far says. `quick`: it is
    /// said without a single step taken for it, so that a bare count counts.
    pub fn unbacked(&self, text: &str, quick: bool) -> Vec<Claim> {
        let text = &prose(text);
        let mut out: Vec<Claim> = Vec::new();
        let add = |out: &mut Vec<Claim>, kind: Kind, said: &str, line: &str| {
            let said = one_line(said);
            if !out.iter().any(|c| c.said == said) {
                out.push(Claim { kind, said, line: one_line(line).chars().take(240).collect(), place: String::new() });
            }
        };
        let before = |at: usize| text[..at].chars().next_back();
        let after = |at: usize| text[at..].chars().next();
        let free = |start: usize| !before(start).is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ',' | '-'));
        let year = f64::from(chrono::Local::now().year());

        for (start, end, said) in contacts(text) {
            if !self.picture && !self.gave(said) {
                add(&mut out, Kind::Contact, said, sentence(text, start, end));
            }
        }
        let rule = re!(r"§+\s?\d+[a-z]?(?: (?:Abs|Satz|Nr)\.? ?\d+)*(?: [A-Z][A-Za-z]*[A-Z]\w*)|§+\s?\d{3,}[\w.]*|\b(?:Section|Article|Art\.|Rule|Directive|Regulation|[A-Z]{2,6})[ -]\d{2,}(?:[:/-]\d+)*");
        for (start, end, said) in each(rule, text, |_, end| !re!(r"^(?:[\w.,]*\d|\s?[%°])").is_match(&text[end..])) {
            if numbers(said).iter().any(|n| !self.has(*n)) {
                add(&mut out, Kind::Rule, said, sentence(text, start, end));
            }
        }
        static VERSION: OnceLock<[Regex; 2]> = OnceLock::new();
        let [version, no_version] = VERSION.get_or_init(|| [
            Regex::new(r"\b[A-Z]{2,}\d?\s[1-9]\d?\.\d\b|\b[A-Z][\w.+#-]{1,30}\s(?:v|version\s)\d+\.\d+(?:\.\d+)*|\b[A-Za-z][\w.+#-]{1,30}\s\d+\.\d+\.\d+\b").unwrap(),
            Regex::new(&format!(r"^(?:\s?{UNIT}|\.\d|[-–]\d|/)")).unwrap(),
        ]);
        for (start, end, said) in each(version, text, |_, end| !no_version.is_match(&text[end..])) {
            let number = said.rsplit(' ').next().unwrap_or(said).trim_start_matches('v');
            // `On 03.05.2026` is a day.
            if re!(r"^\d\d?\.\d\d?\.\d{4}$").is_match(number) {
                continue;
            }
            // A name in small letters may be any word: only in a quick answer.
            if self.words.contains(number) || (!quick && said.starts_with(char::is_lowercase)) || self.reckons(sentence(text, start, end)) {
                continue;
            }
            add(&mut out, Kind::Version, said, sentence(text, start, end));
        }

        static FIGURE: OnceLock<Regex> = OnceLock::new();
        let figure = FIGURE.get_or_init(|| Regex::new(&format!(r"(?:[$€£¥₹]|\b(?:USD|EUR|GBP|CHF|JPY|CAD|AUD))\s?{NUM}|{NUM}\s?(?:[€£¥₹$]|(?:euros?|dollars?|pounds?|cents?|francs?|yen|USD|EUR|GBP|CHF|CAD|AUD)\b)|{NUM}(?:\s?(?:-|–|to|bis)\s?{NUM})?\s?{UNIT}")).unwrap());
        for (start, end, said) in each(figure, text, |start, _| free(start)) {
            let line = sentence(text, start, end);
            if self.is_open(said, line) && !self.theirs(line, said) {
                add(&mut out, Kind::Figure, said, line);
            }
        }
        for (start, end, said) in each(re!(r"(?:1[5-9]\d\d|20[0-4]\d)"), text, |start, end| {
            let (left, right) = (&text[..start], &text[end..]);
            !re!(r"(?:[\d-]|\d )$").is_match(left) && !re!(r"^(?:\d| \d|-\d)").is_match(right)
        }) {
            let line = sentence(text, start, end);
            let n = value(said);
            if !self.has(n) && (n - year).abs() > 2.0 && !names(&format!(" {line}")).is_empty() && !self.reckons(line) && !self.theirs(line, said) {
                add(&mut out, Kind::Year, said, line);
            }
        }
        // Said at once, without a look at anything: there a bare count of
        // something that has a name is remembered too.
        if quick && !text.trim().is_empty() && text.chars().count() <= SHORT {
            for (start, end, said) in each(re!(NUM), text, |start, end| free(start) && !matches!(before(start), Some(':' | '/' | '#')) && !matches!(after(end), Some(':' | '/' | '-' | '%')) && re!(r"^ \p{L}{3,}").is_match(&text[end..])) {
                let line = sentence(text, start, end);
                let n = value(said);
                if self.is_open(said, line) && (n - year).abs() > 2.0 && !capitals(line).is_empty() && !out.iter().any(|c| c.said.contains(said)) {
                    add(&mut out, Kind::Figure, said, line);
                }
            }
        }
        if !self.picture && !all_nouns(text) {
            let bare = re!(r"(?m)^\s*>.*$|\[[^\]\n]*\]").replace_all(text, " ").into_owned();
            let new: Vec<_> = names(&bare).into_iter().filter(|(_, _, name)| !re!(r"\p{Lu}[\w-]+").find_iter(name).any(|w| self.knows(w.as_str()))).collect();
            if new.iter().map(|n| n.2).collect::<HashSet<_>>().len() >= 3 {
                for (start, end, said) in new {
                    add(&mut out, Kind::Name, said, sentence(&bare, start, end));
                }
            }
        }
        out
    }

    /// Numbers that may stand in a picture, and sentences that calculate.
    fn reckons(&self, line: &str) -> bool {
        self.picture || line.contains(['=', '≈', '×']) || counted(line) >= 6
    }

    /// Whether this way to reach somebody was given or read.
    fn gave(&self, contact: &str) -> bool {
        if contact.contains('@') {
            return self.mails.contains(&contact.to_lowercase());
        }
        let all = digits(contact);
        if all.len() >= 8 {
            // With the country in front or without.
            let end = &all[all.len() - 8..];
            return self.rows.iter().any(|row| row.contains(end));
        }
        let named = words(contact).iter().any(|w| self.words.contains(w) && !matches!(w.as_str(), "street" | "road" | "avenue" | "lane" | "drive" | "square" | "court" | "place"));
        named && numbers(contact).iter().all(|n| self.has(*n))
    }

    /// The hours on a page that nobody gave. Only there: a plan or a
    /// timetable is made of hours the agent chose.
    fn hours(&self, page: &str) -> Vec<Claim> {
        let time = re!(r"(\d{1,2})(?:[:.]([0-5]\d))?\s?(?i:am|pm|a\.m\.|p\.m\.|Uhr)|([01]?\d|2[0-3]):([0-5]\d)");
        let mut out: Vec<Claim> = Vec::new();
        for (start, end, said) in each(time, page, |start, end| {
            let (left, right) = (page[..start].chars().next_back(), page[end..].chars().next());
            !left.is_some_and(|c| c.is_alphanumeric() || ".:,".contains(c)) && !right.is_some_and(|c| c.is_alphanumeric() || c == ':')
        }) {
            let of = numbers(said);
            let Some(hour) = of.first().copied() else { continue };
            let other = if hour > 12.0 { hour - 12.0 } else { hour + 12.0 };
            let given = (self.has(hour) || self.has(other)) && time.captures(said).is_some_and(|c| c.get(2).or(c.get(4)).is_none_or(|m| m.as_str() == "00" || self.has(value(m.as_str()))));
            if !given && !out.iter().any(|c| c.said == said) {
                out.push(Claim { kind: Kind::Contact, said: one_line(said), line: one_line(sentence(page, start, end)), place: String::new() });
            }
        }
        out
    }

    /// Whether a figure is neither seen, nor rounded, nor worked out.
    fn is_open(&self, said: &str, line: &str) -> bool {
        if self.reckons(line) {
            return false;
        }
        let all: Vec<(f64, &str)> = re!(NUM).find_iter(said).map(|m| (value(m.as_str()), m.as_str())).collect();
        let open: Vec<f64> = all.iter().filter(|(n, text)| !self.has(*n) && !self.rounds(*n, text)).map(|(n, _)| *n).collect();
        let beside = numbers(line);
        let most = all.iter().map(|(n, _)| *n).fold(0.0, f64::max);
        !open.is_empty() && most > 12.0 && !(said.ends_with('%') && most == 100.0) && !open.iter().all(|n| self.follows(*n, &beside))
    }

    /// Whether a sentence is about the person's own files.
    fn theirs(&self, line: &str, said: &str) -> bool {
        let own = words(&line.replace(said, " "));
        own.is_empty() || own.iter().filter(|w| self.theirs.contains(*w)).count() * 10 >= own.len() * 6 || capitals(line).iter().any(|c| self.their_names.contains(c))
    }
}

/// What a call types into a page or a window, also in its steps.
pub fn typed(input: &Value) -> String {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Array(all) => all.iter().for_each(|v| match v.as_str() {
                Some(line) => out.extend(line.strip_prefix("type ").map(str::to_string)),
                None => walk(v, out),
            }),
            Value::Object(o) => {
                out.extend(["text", "value"].iter().filter_map(|k| o.get(*k)?.as_str()).map(str::to_string));
                out.extend(o.get("fields").and_then(Value::as_object).into_iter().flat_map(|f| f.values()).filter_map(Value::as_str).map(str::to_string));
                ["steps", "actions", "params"].iter().filter_map(|k| o.get(*k)).for_each(|v| walk(v, out));
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(input, &mut out);
    out.join("\n")
}

/// The words of a text in small letters, for asking whether it spoke of
/// something.
fn words_and_names(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 2).map(str::to_string).collect()
}

/// Whether an answer says that something cannot be done, is not known or
/// does not exist. A few languages, and only the plain ways to say it.
pub fn gives_up(answer: &str) -> Option<String> {
    let text = prose(answer);
    let found = re!(r"(?i)\b(?:(?:does|do|did)(?: not|n['’]t) exist|there(?: is|['’]s) no (?:such|way|command|option|built-in|official|known)|no such (?:\w+ ){0,2}(?:exists?|thing)|(?:is|it['’]s) not (?:possible|supported)|(?:is|it['’]s) impossible|I (?:do not|don['’]t) know|I(?: am|['’]m) not (?:sure|aware)|I (?:cannot|can['’]t|could not|couldn['’]t) (?:find|tell|say|determine|solve|get)|gibt es (?:nicht|keine?n?)|ist (?:das )?nicht möglich|(?:das )?weiß ich nicht|ich weiß (?:es )?nicht|ich kann (?:das |es )?nicht (?:sagen|finden)|n['’]existe pas|je ne sais pas|no existe|no lo sé)\b").find(&text)?;
    Some(one_line(sentence(&text, found.start(), found.end())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(name: &str, input: Value) -> Message {
        Message::assistant_blocks(vec![Block::ToolUse { id: "t1".into(), name: name.into(), input }])
    }

    fn result(text: &str) -> Message {
        Message::user_blocks(vec![Block::ToolResult { tool_use_id: "t1".into(), content: text.into(), is_error: false }])
    }

    fn said(claims: &[Claim]) -> Vec<&str> {
        claims.iter().map(|c| c.said.as_str()).collect()
    }

    fn asked(text: &str) -> Seen {
        let mut seen = Seen::default();
        seen.message(&Message::from_person(text, text));
        seen
    }

    #[test]
    fn what_is_remembered_is_told_from_what_was_read() {
        let mut seen = asked("make cube.html with three.js");
        let page = json!({"file_path": "cube.html", "content": "<script type=\"module\">import * as T from 'https://unpkg.com/three@0.160.0/build/three.module.js'; import x from '@scope/kit@2.1.0'; const speed = 340.5;</script>"});
        let found = seen.message(&call("Write", page.clone()));
        assert_eq!(said(&found), ["three@0.160.0", "@scope/kit@2.1.0"]);
        assert!(found.iter().all(|c| c.kind == Kind::Pin && c.place == "cube.html"));
        assert!(seen.message(&call("Write", page)).is_empty(), "once");

        let mut seen = asked("add the table");
        seen.message(&call("Read", json!({"file_path": "package.json"})));
        seen.message(&result("{\"dependencies\": {\"left-table\": \"4.2.0\"}}"));
        assert!(seen.message(&call("Write", json!({"file_path": "a.js", "content": "import t from 'left-table@4.2.0'"}))).is_empty());
        // The version of the person's own package is theirs to choose.
        let own = json!({"file_path": "package.json", "content": "{\"version\": \"1.0.0\", \"dependencies\": {\"zod\": \"^3.22.4\"}}"});
        assert_eq!(said(&seen.message(&call("Write", own))), ["zod@3.22.4"]);
        assert_eq!(said(&seen.message(&call("Bash", json!({"command": "pip install numpy==1.26.4"})))), ["numpy==1.26.4"]);
    }

    /// 282 by 22 is 12.82: a remembered price that the clock seemed to back.
    #[test]
    fn the_clock_and_the_names_of_folders_back_no_figure() {
        let pay = "The minimum wage is 12.82 euros an hour.";
        let after = |text: &str| {
            let mut seen = asked("write the leaflet for our staff");
            seen.message(&Message::user_text(text));
            seen.message(&call("Write", json!({"file_path": "leaflet.md", "content": pay})))
        };
        assert_eq!(said(&after("<environment>\nStarted 2027-01-02 11:22, working directory /tmp/282\n</environment>")), ["12.82 euros"]);
        assert!(after("282 euros for 22 hours").is_empty());
        assert!(after("<environment>\nwage.txt: 12.82 euros an hour\n</environment>").is_empty());
    }

    #[test]
    fn prices_rules_and_counts_said_from_memory_are_named() {
        let say = |ask: &str, text: &str| said(&asked(ask).message(&Message::assistant_text(text))).join(" | ");
        assert_eq!(say("what is the minimum wage in Germany", "The minimum wage is 12.82 euros an hour."), "12.82 euros");
        assert_eq!(say("wie viel ist der mindestlohn", "Der Mindestlohn beträgt 12,82 € je Stunde."), "12,82 €");
        assert_eq!(say("how many moons does Saturn have", "Right now Saturn has 146 confirmed moons."), "146");
        assert_eq!(say("we have ripgrep 13", "Yes, that came with ripgrep 13.0.0 and works."), "ripgrep 13.0.0");
        assert_eq!(say("may my neighbour do that", "No, § 906 BGB forbids it."), "§ 906 BGB");
        assert_eq!(say("who built it", "It was finished by Ada Lovelace in 1843."), "1843");
    }

    #[test]
    fn a_way_to_reach_somebody_that_nobody_gave_is_named() {
        let page = |ask: &str, name: &str, text: &str| said(&asked(ask).message(&call("Write", json!({"file_path": name, "content": text})))).join(" | ");
        let shop = "a page for my shoe repair in Leith, open Tuesday to Saturday from 9 to 5";
        assert_eq!(page(shop, "index.html", "<p>Tuesday 9:00 am – 5:00 pm</p><p>Ring ahead if you like: <b>07700 900123</b>, or write to hello@leithsoles.co.uk.</p><p>12 Bonnington Road</p>"), "07700 900123 | hello@leithsoles.co.uk | 12 Bonnington Road");
        assert_eq!(page("Einladung zum Sommerfest", "einladung.txt", "Anmeldung unter 030 1234567 oder in der Lindenstraße 14."), "030 1234567 | Lindenstraße 14");
        assert_eq!(page("a page for my bakery", "index.html", "<td>Monday</td><td>07:30 – 18:00</td>"), "07:30 | 18:00");
        // Given, in whatever form; a gap; and what only looks like it.
        let known = "our number is +44 7700 900123, mail Hello@LeithSoles.co.uk, we are at Bonnington Road 12, open 7 to 17:30";
        assert_eq!(page(known, "index.html", "<p>07700 900123, hello@leithsoles.co.uk, 12 Bonnington Road, 7 am to 5:30 pm</p>"), "");
        assert_eq!(page("a letter to the neighbours", "letter.txt", "On 03.05.2026 the skip comes. [Your phone number] or name@example.com. Clone git@github.com:a/b. It took 0.123456789 s."), "");
        assert_eq!(page("draw the board", "board.txt", "  0123456\n54 squares are left: 0123456 54"), "");
        assert_eq!(page("plan my day", "plan.md", "- 8:00 breakfast\n- 9:30 the letters"), "");
        assert_eq!(page("test the form", "form.test.js", "fill('07700 900123')"), "");
    }

    #[test]
    fn talk_sums_and_the_persons_own_things_are_silent() {
        let mut seen = asked("what did we take in May, by takings.csv");
        seen.message(&call("Read", json!({"file_path": "takings.csv"})));
        seen.message(&result("day,euros\n2026-05-02,412.50\n2026-05-16,951.75\n"));
        let answer = Message::assistant_text("In May you took 1,364.25 euros, 682.13 euros on average; the best day was 16 May with 951.75 euros.");
        assert_eq!(seen.message(&answer), []);
        // More rows than two, and one of them above a thousand.
        let mut seen = asked("what did we take in May, by takings.csv");
        seen.message(&call("Read", json!({"file_path": "takings.csv"})));
        seen.message(&result("     1\tday,euros\n     2\t2026-05-02,412.50\n     3\t2026-05-09,388.20\n     4\t2026-05-16,1951.75\n     5\t2026-05-23,476.05\n     6\t2026-06-06,501.00\n"));
        assert_eq!(seen.message(&Message::assistant_text("In May you took 3,228.50 euros, 807.13 euros on average.")), []);
        assert_eq!(seen.message(&Message::assistant_text("In June last year it was 3,410.70 euros.")).len(), 1);
        for (ask, text) in [
            ("good evening to you", "Good evening! I am well, thank you."),
            ("what is 17 times 23", "17 × 23 = 391."),
            ("center a div", "Use `margin: 0 auto` and give it a width of 100%."),
            ("write a story", "The road began where the marsh ended. Nobody had walked it for years."),
        ] {
            assert_eq!(asked(ask).message(&Message::assistant_text(text)), [], "{text}");
        }
    }

    #[test]
    fn an_answer_that_gives_up_is_known_by_its_words() {
        for text in ["No, such a command does not exist in git.", "I don't know which one it is.", "Das ist nicht möglich.", "There is no such option."] {
            assert!(gives_up(text).is_some(), "{text}");
        }
        for text in ["All three files are renamed.", "There is no water in the boat.", "`does not exist` is what the test prints."] {
            assert_eq!(gives_up(text), None, "{text}");
        }
    }
}
