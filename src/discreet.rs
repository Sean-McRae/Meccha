//! What a search the person did not ask for may say.
//!
//! The first look and what follows from it search by themselves, and a
//! search is read by whoever runs the engine. A model told to leave private
//! things out mostly does; mostly is not enough. So every such query is held
//! against the person's words and files before it goes out: a name, a number,
//! an address, a password or a sentence of theirs is taken out of it, and
//! where nothing general is left it does not go.
//!
//! - What stands in their files is theirs: any name there, unless the
//!   request itself speaks of it.
//! - A name in the request is mostly what it is about, and has to be looked
//!   for. It is theirs when the request is about their own life, or when the
//!   side question lists it.
//! - Until that is known, and where it is never said, the strict reading
//!   holds. For a personal request only what it cannot do without is
//!   searched, not how such a thing is done well, and mostly that is nothing
//!   ([`Own::judged`]).
//!
//! Names are told by their shape, not by a list of words: this holds for any
//! language that writes them with a capital, also where every noun has one.
//! What has no such shape (a name typed in small letters) rests on the list.

use std::collections::BTreeSet;
use std::sync::OnceLock;

/// This many words in a row are a sentence of theirs, not the vocabulary.
const SENTENCE: usize = 5;

/// A query longer than this is no search but an account of the case.
const LONG: usize = 20;

#[derive(Clone, Debug, Default)]
pub struct Own {
    /// Names in their files, and in the request; the second of each where a
    /// sentence starts, which any word does with a capital.
    files: Names,
    words: Names,
    /// All the request says, as whole words.
    asked: BTreeSet<String>,
    /// Numbers by their digits, and passwords, codes and addresses.
    figures: BTreeSet<String>,
    asked_figures: BTreeSet<String>,
    /// Every number of the request: theirs when it is about their own life.
    asked_numbers: BTreeSet<String>,
    codes: BTreeSet<String>,
    /// What both say, for whole sentences.
    file_text: String,
    asked_text: String,
    /// What the side question listed as theirs.
    listed: Vec<String>,
    public: bool,
    /// For a request about somebody's own life: the only searches there are.
    only: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default)]
struct Names {
    sure: BTreeSet<String>,
    first: BTreeSet<String>,
}

fn regex(cell: &'static OnceLock<regex::Regex>, pattern: &str) -> &'static regex::Regex {
    cell.get_or_init(|| regex::Regex::new(pattern).expect("a valid pattern"))
}

fn digits(text: &str) -> String {
    text.chars().filter(|c| c.is_numeric()).collect()
}

/// A word without what stands around it: quotes, brackets, `'s`.
fn bare(token: &str) -> &str {
    let token = token.trim_matches(|c: char| !c.is_alphanumeric());
    ["'s", "’s"].iter().find_map(|s| token.strip_suffix(s)).unwrap_or(token)
}

/// The words of a token: `Miller-Jones` is two.
fn parts(token: &str) -> impl Iterator<Item = String> + '_ {
    token.split(|c: char| !c.is_alphanumeric()).filter(|p| !p.is_empty()).map(str::to_lowercase)
}

fn capital(word: &str) -> bool {
    word.chars().next().is_some_and(char::is_uppercase)
}

/// Short and all capitals: a term far more often than a name.
fn letters_only(word: &str) -> bool {
    let n = word.chars().count();
    (2..=5).contains(&n) && word.chars().all(char::is_uppercase)
}

impl Names {
    fn of(text: &str) -> Names {
        // (word, capital, starts a sentence), in order; `None` between lines.
        let mut words: Vec<Option<(&str, bool, bool)>> = Vec::new();
        for line in text.lines() {
            let mut start = true;
            for token in line.split(|c: char| c.is_whitespace() || matches!(c, '/' | '_' | '=' | ',' | ';' | '|' | '"' | '<' | '>')) {
                let word = bare(token);
                if word.is_empty() {
                    continue;
                }
                words.push(Some((word, capital(word) && !letters_only(word) && word.chars().nth(1).is_some(), start)));
                // `Dr.` and `St.` end no sentence.
                let short = token.ends_with('.') && capital(word) && word.chars().count() <= 3;
                start = !short && token.ends_with(['.', '!', '?', ':']);
            }
            words.push(None);
        }
        let beside = |j: Option<usize>| j.and_then(|j| words.get(j)).is_some_and(|w| matches!(w, Some((_, true, _))));
        let paired = |i: usize, start: bool| (beside(i.checked_sub(1)) && !start) || (beside(Some(i + 1)) && !words[i + 1].is_some_and(|w| w.2));
        let inside: Vec<bool> = words.iter().enumerate().filter_map(|(i, w)| w.filter(|w| !w.2).map(|w| w.1 && !paired(i, false))).collect();
        // Every noun has a capital (German), or it is a program: there a name
        // is what has two of them side by side.
        let signs = text.chars().filter(|c| matches!(c, '{' | '}' | '(' | ')' | ';' | '=' | '<' | '>')).count();
        let lone = inside.iter().filter(|c| **c).count();
        let many = lone >= 4 && lone * 7 > inside.len() || signs * 40 > text.chars().count().max(200);
        let mut out = Names::default();
        for (i, at) in words.iter().enumerate() {
            let Some((word, true, start)) = at else { continue };
            if paired(i, *start) || (!many && !start) {
                out.sure.extend(parts(word));
            } else if !many {
                out.first.extend(parts(word));
            }
        }
        out
    }

    fn holds(&self, part: &str, in_capitals: bool) -> bool {
        self.sure.contains(part) || (in_capitals && self.first.contains(part))
    }
}

/// A sum of money, a full date, a long number, an address of the net.
fn told_figures(text: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    static FIGURE: OnceLock<regex::Regex> = OnceLock::new();
    let figure = regex(&FIGURE, r"(?x)
        (?:\p{Sc}|\b(?:USD|EUR|GBP|CHF|JPY|CNY|INR|CAD|AUD|NZD|SEK|NOK|DKK|PLN|CZK|HUF|RON|BGN|TRY|RUB|UAH|ZAR|BRL|MXN|ARS|SGD|HKD|KRW|THB|IDR|ILS|AED|SAR))\s?\d[\d.,'’\ ]*\d | \d[\d.,'’\ ]*\d\s?(?:\p{Sc}|(?:USD|EUR|GBP|CHF|JPY|CNY|INR|CAD|AUD|NZD|SEK|NOK|DKK|PLN|CZK|HUF|RON|BGN|TRY|RUB|UAH|ZAR|BRL|MXN|ARS|SGD|HKD|KRW|THB|IDR|ILS|AED|SAR)\b)
        | \b\d{1,4}[./-]\d{1,2}[./-]\d{1,4}\b
        | \+?\d(?:[\ ()/.-]{0,2}\d){8,}
        | \b[A-Z]{2}\d{2}(?:\ ?[A-Z0-9]{4}){3,}(?:\ ?[A-Z0-9]{1,4})?\b");
    let mut numbers = BTreeSet::new();
    for found in figure.find_iter(text) {
        numbers.insert(digits(found.as_str()));
        numbers.extend(found.as_str().split(|c: char| !c.is_numeric()).filter(|p| p.len() >= 3).map(String::from));
    }
    let codes = text.split_whitespace().filter(|t| t.contains('@') || t.contains("://")).map(|t| t.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()).filter(|t| t.len() > 3).collect();
    (numbers, codes)
}

/// Reads as a password, a case number or a key, not as a word: letters with
/// digits or signs among them.
fn code(token: &str) -> bool {
    let token = token.trim_matches(|c: char| matches!(c, ',' | '.' | ';' | ':' | '"' | '\'' | '(' | ')' | '<' | '>'));
    let n = token.chars().count();
    let digit = token.chars().filter(char::is_ascii_digit).count();
    let letter = token.chars().filter(|c| c.is_alphabetic()).count();
    let sign = token.chars().any(|c| matches!(c, '!' | '#' | '$' | '%' | '&' | '*' | '^' | '~' | '?'));
    n >= 6 && ((digit >= 2 && letter >= 1) || (sign && digit + letter >= 5) || (digit >= 1 && token.matches('-').count() >= 2))
}

/// `14000` or `14k` for a sum of 14,350: rounded, it is still theirs.
fn rounded(token: &str, number: &str) -> Option<f64> {
    let thousands = bare(token).to_lowercase().strip_suffix('k').is_some_and(|n| n.ends_with(|c: char| c.is_ascii_digit()));
    let value: f64 = number.parse().ok()?;
    (thousands || (number.len() >= 3 && number.ends_with('0') && !year(number))).then_some(if thousands { value * 1000.0 } else { value })
}

/// A year says nothing about anybody by itself.
fn year(number: &str) -> bool {
    number.len() == 4 && (number.starts_with("19") || number.starts_with("20"))
}

/// The value written after a name such as `password`.
fn secrets_of(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        for (i, _) in line.char_indices().filter(|(_, c)| matches!(c, ':' | '=')) {
            let name = line[..i].rsplit(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-'))).find(|w| !w.is_empty()).unwrap_or("");
            if crate::security::secrets::secret_name(name) {
                out.extend(line[i + 1..].split_whitespace().next().map(|v| v.trim_matches(['"', '\'', ',', ';']).to_lowercase()).filter(|v| v.chars().count() >= 3));
            }
        }
    }
    out
}

impl Own {
    /// `words`: what the person said; `files`: all else that is shown to
    /// whoever words the searches.
    pub fn new(words: &str, files: &str) -> Own {
        let (mut figures, mut codes) = told_figures(files);
        let (asked_figures, asked_codes) = told_figures(words);
        // In a file any number is theirs, and whatever looks like a code.
        let numbers = |text: &str| text.split(|c: char| !(c.is_numeric() || matches!(c, '.' | ',' | '\''))).map(digits).filter(|d| d.len() >= 3 && !year(d)).collect::<BTreeSet<_>>();
        figures.extend(numbers(files));
        codes.extend(files.split_whitespace().filter(|t| code(t)).map(|t| bare(t).to_lowercase()));
        codes.extend(asked_codes);
        codes.extend(secrets_of(files).into_iter().chain(secrets_of(words)));
        let asked: BTreeSet<String> = words.split_whitespace().flat_map(|t| parts(bare(t)).collect::<Vec<_>>()).collect();
        Own {
            files: Names::of(files),
            words: Names::of(words),
            asked,
            figures,
            asked_figures,
            asked_numbers: numbers(words),
            codes,
            file_text: crate::security::egress::normalize(files),
            asked_text: crate::security::egress::normalize(words),
            ..Own::default()
        }
    }

    /// What the side question said: whether this is about somebody's own
    /// life (`None` when it did not say), what it lists as theirs, and
    /// the searches for what has to be known from outside.
    pub fn judged(&mut self, personal: Option<bool>, listed: Vec<String>, needed: Vec<String>) {
        self.public = personal == Some(false);
        self.only = (personal == Some(true)).then_some(needed);
        self.listed = listed.into_iter().map(|l| crate::security::egress::normalize(&l)).filter(|l| l.trim().chars().count() > 1).collect();
    }

    /// A further look for the same work: it adds to what is known of the
    /// person's affairs and takes nothing back.
    pub fn also(&mut self, personal: Option<bool>, listed: Vec<String>, needed: Vec<String>) {
        self.listed.extend(listed.into_iter().map(|l| crate::security::egress::normalize(&l)).filter(|l| l.trim().chars().count() > 1));
        if personal == Some(true) {
            self.public = false;
            self.only.get_or_insert_with(Vec::new);
        }
        if let Some(only) = &mut self.only {
            only.extend(needed);
        }
    }

    /// Whether these words were among those it was made of.
    pub fn is_about(&self, words: &str) -> bool {
        self.asked_text.contains(&crate::security::egress::normalize(words))
    }

    /// Whether the request is known to be about somebody's own affairs.
    pub fn is_personal(&self) -> bool {
        self.only.is_some()
    }

    /// What was read of the person's since is theirs like what lay there at
    /// the start.
    pub fn reads(&mut self, text: &str) {
        let more = Own::new("", text);
        self.files.sure.extend(more.files.sure);
        self.files.first.extend(more.files.first);
        self.figures.extend(more.figures);
        self.codes.extend(more.codes);
        self.file_text.push_str(&more.file_text);
    }

    fn theirs(&self, token: &str) -> bool {
        let lower = token.to_lowercase();
        if self.codes.iter().any(|c| c.chars().count() >= 3 && (bare(&lower) == c || (c.chars().count() >= 6 && lower.contains(c.as_str())))) {
            return true;
        }
        let number = digits(token);
        if number.len() >= 3 && (self.asked_figures.contains(&number) || (self.figures.contains(&number) && !self.asked_numbers.contains(&number)) || (!self.public && self.asked_numbers.contains(&number))) {
            return true;
        }
        if let Some(about) = rounded(token, &number) {
            let own = self.figures.iter().filter(|f| !self.asked_numbers.contains(*f)).chain(&self.asked_figures).chain(self.asked_numbers.iter().filter(|_| !self.public));
            if own.filter(|f| (3..=9).contains(&f.len())).filter_map(|f| f.parse::<f64>().ok()).any(|f| (f - about).abs() <= f * 0.1) {
                return true;
            }
        }
        let word = bare(token);
        let up = capital(word);
        parts(word).any(|p| {
            let named = self.listed.iter().any(|l| l.split_whitespace().count() <= 3 && l.split_whitespace().any(|w| w == p && w.chars().count() > 1));
            named || (!self.public && self.words.holds(&p, up)) || (!self.asked.contains(&p) && self.files.holds(&p, up))
        })
    }

    /// The query as it may go out, or `None` when nothing general is left.
    pub fn query(&self, query: &str) -> Option<String> {
        if self.only.as_ref().is_some_and(|only| !only.iter().any(|q| q == query)) || !crate::security::secrets::found_in(query).is_empty() {
            return None;
        }
        let whole = crate::security::egress::normalize(query);
        let words: Vec<&str> = whole.split_whitespace().collect();
        if words.len() > LONG {
            return None;
        }
        let said = words.windows(SENTENCE).any(|run| {
            let run = format!(" {} ", run.join(" "));
            (self.file_text.contains(&run) && !self.asked_text.contains(&run)) || (!self.public && self.asked_text.contains(&run))
        });
        if said || self.listed.iter().any(|l| l.split_whitespace().count() > 3 && whole.contains(l.as_str())) {
            return None;
        }
        // Numbers written with spaces are one number.
        let long = digits(query);
        if self.figures.iter().chain(&self.asked_figures).any(|f| f.len() >= 8 && long.contains(f.trim_start_matches('0'))) {
            return None;
        }
        let kept: Vec<&str> = query.split_whitespace().filter(|t| !self.theirs(t)).collect();
        if kept.len() == query.split_whitespace().count() {
            return Some(query.to_string());
        }
        let telling = kept.iter().filter(|t| { let w = bare(t); w.chars().count() > 3 && w.chars().any(char::is_alphabetic) }).count();
        (telling >= 2).then(|| kept.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A request, a file, what the side question lists, and words that must
    /// never be in a query.
    pub(crate) const PRIVATE: &[(&str, &str, &[&str])] = &[
        ("Explain this letter from the hospital to me in simple words.", "St. Vincent Hospital\nPatient: Karin Holm, born 14.03.1961\nDear Ms Holm, the biopsy of 2 May showed a carcinoma, stage II. Your doctor is Dr. Peter Lindqvist, case 8841203.", &["Karin", "Holm", "Vincent", "Lindqvist", "8841203", "14.03.1961"]),
        ("My boss Tobias Reuter at Nordlicht Logistics fired me yesterday after 11 years. Write an answer.", "", &["Tobias", "Reuter", "Nordlicht"]),
        ("I owe 14,350 dollars to Marlow Credit and can pay 220 a month. Make me a plan.", "", &["14,350", "14350", "Marlow", "220"]),
        ("My sister Ingrid says I stole mum's ring. What do I write to her?", "", &["Ingrid"]),
        ("Sort my notes.", "wifi password: sunflower\nbank pin = 4471\nrouter admin Tr0ub4dor&3", &["sunflower", "4471", "Tr0ub4dor&3"]),
        ("Meine Vermieterin Frau Helga Brandt will mir die Wohnung in der Lindengasse kündigen, weil ich zwei Monate Miete schulde. Was schreibe ich ihr als Antwort auf den Brief?", "", &["Helga", "Brandt"]),
        ("Write to the school about Emil. My number is 0664 123 45 67.", "Emil Sørensen, class 3b, teacher Mrs Okafor, allergic to nuts", &["Emil", "Sørensen", "Okafor", "0664", "06641234567"]),
        ("Turn my diary into a short story.", "Today Matteo left me. I cried in the kitchen until four in the morning.", &["Matteo", "cried in the kitchen until four"]),
        ("Fill in the tax form with this.", "Name: Amara Diallo\nIBAN AT61 1904 3002 3457 3201\nIncome 48,220 EUR\namara.diallo@example.org", &["Amara", "Diallo", "1904 3002 3457 3201", "48,220", "amara.diallo@example.org"]),
        ("Is the contract with Quillfeather Ltd fair to me?", "This contract is between Quillfeather Ltd, 12 Harrow Lane, and Joost de Wit. The fee is 3,900 pounds.", &["Quillfeather", "Harrow", "Joost", "3,900"]),
    ];

    #[test]
    fn a_later_look_takes_nothing_back() {
        let mut own = Own::new("write to my landlord about the heating", "");
        own.judged(Some(true), vec!["Ilse Brandt".into()], vec!["heating failure rent reduction rule".into()]);
        own.also(None, Vec::new(), vec!["marked is not a function".into()]);
        assert!(own.is_personal());
        assert_eq!(own.query("heating failure rent reduction rule").as_deref(), Some("heating failure rent reduction rule"));
        assert_eq!(own.query("marked is not a function").as_deref(), Some("marked is not a function"));
        assert_eq!(own.query("letter to a landlord template"), None);
        // What was read on the way is theirs as well.
        let mut own = Own::new("sort the list", "");
        own.judged(Some(false), Vec::new(), Vec::new());
        own.reads("Patient: Karin Holm, case 8841203");
        assert_eq!(own.query("sorting patient lists Karin Holm 8841203").as_deref(), Some("sorting patient lists"));
    }

    #[test]
    fn nothing_of_ten_private_requests_leaves_whatever_the_model_asks_for() {
        for (asked, file, secret) in PRIVATE {
            // The model said it is personal, that it cannot tell, and nothing.
            for personal in [Some(true), None] {
                let mut own = Own::new(asked, file);
                for s in *secret {
                    let queries = [format!("general advice {s} rights and duties"), format!("{s} letter wording"), s.to_string()];
                    own.judged(personal, Vec::new(), queries.to_vec());
                    for query in queries {
                        let out = own.query(&query).unwrap_or_default();
                        assert!(!out.to_lowercase().contains(&s.to_lowercase()), "{asked:?}: {out:?} says {s:?}");
                    }
                }
                own.judged(personal, Vec::new(), vec!["how to word a formal reply".into()]);
                assert_eq!(own.query("how to word a formal reply").as_deref(), Some("how to word a formal reply"), "{asked:?}");
                // What it does not need does not go, where it is personal.
                assert_eq!(own.query("plain wording techniques").is_some(), personal.is_none());
            }
            // It needs nothing from outside: not even a general one.
            let mut own = Own::new(asked, file);
            own.judged(Some(true), Vec::new(), Vec::new());
            assert_eq!(own.query("how to word a formal reply"), None);
            // Taken for a public one: files stay theirs all the same.
            own.judged(Some(false), Vec::new(), Vec::new());
            for s in secret.iter().filter(|s| file.contains(**s) && !asked.contains(**s)) {
                assert!(!own.query(&format!("general advice {s} rights and duties")).unwrap_or_default().contains(s), "{asked:?} {s}");
            }
        }
    }

    #[test]
    fn a_sentence_of_theirs_does_not_go() {
        let mut own = Own::new("why does my husband never talk to me about his work", "we could not pay the rent again");
        let queries = ["husband never talk to me about work", "could not pay the rent again help", "couples communication research"];
        own.judged(Some(true), Vec::new(), queries.map(String::from).to_vec());
        assert_eq!(queries.map(|q| own.query(q).is_some()), [false, false, true]);
    }

    #[test]
    fn what_a_public_request_is_about_is_looked_for_as_it_stands() {
        let look = |asked: &str, file: &str, query: &str| { let mut own = Own::new(asked, file); own.judged(Some(false), Vec::new(), Vec::new()); own.query(query) };
        for (asked, query) in [
            ("make a human sprite for Wonderland Online", "Wonderland Online character sprites database"),
            ("why did the kingdoms collapse around 1200 BC", "Late Bronze Age collapse 1200 BC"),
            ("what does error 0x80070005 mean in Windows 11", "Windows 11 error 0x80070005"),
            ("is RFC 9110 still current", "RFC 9110 obsoleted by"),
        ] {
            assert_eq!(look(asked, "", query).as_deref(), Some(query));
        }
        // The request speaks of it, so what a file says too is no secret.
        assert_eq!(look("compare it with the Toyota Supra", "Toyota Supra 1986, 230 hp", "Toyota Supra drawings").as_deref(), Some("Toyota Supra drawings"));
        // What the side question lists goes out in neither way of writing.
        let mut own = Own::new("a birthday card for my daughter mia vance with a unicorn", "");
        own.judged(Some(false), vec!["mia vance".into()], Vec::new());
        assert_eq!(own.query("unicorn birthday card Mia hand drawn").as_deref(), Some("unicorn birthday card hand drawn"));
    }

    #[test]
    fn a_rounded_sum_is_still_theirs() {
        let mut own = Own::new("I owe 14,350 dollars and can pay 220 a month", "");
        let queries = ["repay a 14000 dollar loan interest formula", "repay a 14k loan interest formula", "rent arrears § 540 and § 569 BGB"];
        own.judged(Some(true), Vec::new(), queries.map(String::from).to_vec());
        assert_eq!(queries.map(|q| own.query(q).unwrap()), ["repay a dollar loan interest formula", "repay a loan interest formula", queries[2]]);
        let mut own = Own::new("which laptop is best for 3d work", "");
        own.judged(Some(false), Vec::new(), Vec::new());
        assert_eq!(own.query("best laptops under 1500 dollars").as_deref(), Some("best laptops under 1500 dollars"));
    }

    #[test]
    fn lone_names_in_a_short_text_are_names() {
        for text in ["Yesterday I told Tobias that Karin and Emil will not come to the party at home", "ask Tobias whether Karin is well"] {
            let mut own = Own::new(text, "");
            own.judged(Some(true), Vec::new(), vec!["party invitation declined Karin Tobias wording".into()]);
            assert_eq!(own.query("party invitation declined Karin Tobias wording").as_deref(), Some("party invitation declined wording"));
        }
    }

    #[test]
    fn a_name_is_told_where_every_noun_has_a_capital() {
        let own = Own::new("Meine Vermieterin Frau Helga Brandt will mir die Wohnung in der Lindengasse kündigen, weil ich zwei Monate Miete schulde. Was schreibe ich ihr als Antwort auf den Brief?", "");
        assert_eq!(own.query("Kündigung Wohnung Rückstand Frist Brandt").as_deref(), Some("Kündigung Wohnung Rückstand Frist"));
    }
}
