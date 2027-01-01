//! A door code or a password said in passing. What one chat hands on to the
//! next without being asked goes without it: the log still has it, so whoever
//! asks for it is told, and nobody else is. Keys and tokens with a shape of
//! their own are known in [`crate::security::secrets`]; this is for what only
//! the sentence gives away, "the code for the door is 4417".
//!
//! There is one gate, [`for_another_chat`], for every way that words take from
//! chat to chat by themselves: the last messages, what was kept of them, what
//! matches a request, what the person had to add last time, how similar work
//! went, what helped against an error, why a line stands there, what is
//! learned from the log, and what Meccha itself writes into a brain. What
//! somebody put down to be remembered is theirs and stays whole. When the
//! agent puts one down with its Memory tool, that is asked once: did the
//! person want it?

use std::borrow::Cow;
use std::ops::Range;

/// Stands where one was.
pub const LEFT_OUT: &str = "(left out)";

struct Word<'a> {
    /// Without the marks around it.
    bare: &'a str,
    at: usize,
    low: String,
    /// `code: 4417`, `code=4417`.
    points: bool,
    /// A mark after it, so what follows is another matter.
    stops: bool,
}

impl Word<'_> {
    fn end(&self) -> usize {
        self.at + self.bare.len()
    }
    fn is(&self, list: &[&str]) -> bool {
        list.contains(&self.low.as_str())
    }
    fn digits(&self) -> usize {
        self.bare.chars().filter(char::is_ascii_digit).count()
    }
}

const LINKS: &[&str] = &["is", "are", "was", "to", "it's", "ist", "war", "lautet", "heißt", "auf", "est", "es", "era", "é", "è", "jest", "->", "→"];
const FILLERS: &[&str] = &["now", "still", "again", "currently", "jetzt", "nun", "noch", "wieder", "maintenant", "ahora"];
const AND: &[&str] = &["and", "or", "und", "oder", "et", "ou", "y", "e", "o"];
/// After a number these go on with the sentence; a noun there counts things.
const GOES_ON: &[&str] = &["for", "but", "at", "on", "since", "until", "so", "if", "when", "please", "für", "aber", "am", "an", "seit", "bis", "bitte", "pour", "para", "per"];
/// Codes that everybody may know.
const PUBLIC: &[&str] = &[
    "error", "exit", "status", "return", "response", "http", "zip", "post", "postal", "country", "area", "dialling", "dialing", "source", "colour", "color", "hex", "promo", "discount", "product", "article", "language", "currency", "airport", "bar", "qr", "uni", "op", "geo",
    "fehler", "quell", "länder", "farb", "if", "let", "while", "when",
];
const PASSWORDS: &[&str] = &["password", "passcode", "passphrase", "passwort", "kennwort", "wachtwoord", "contraseña", "senha", "hasło", "пароль", "パスワード", "密码", "密碼", "비밀번호"];
/// Before the word, it is one certain password and not passwords in general.
const THE: &[&str] = &["the", "my", "our", "your", "his", "her", "their", "new", "old", "das", "mein", "unser", "dein", "ihr", "neue", "neues", "la", "mi", "tu", "minha", "il", "het", "mijn"];
/// "It is 4417", after a sentence that names a code.
const THEY: &[&str] = &["it", "that", "es", "das", "sie", "er"];
const THEY_ARE: &[&str] = &["it's", "that's", "c'est", "it’s", "that’s", "c’est"];
const OPENS: &[&str] = &["opens", "unlocks", "öffnet", "ouvre", "abre", "apre"];
/// "The password is wrong" says none.
const NONE: &[&str] = &["not", "never", "always", "wrong", "right", "required", "needed", "missing", "asked", "stored", "kept", "set", "empty", "expired", "gone", "too", "in", "on", "for", "from", "with", "the", "a", "nicht", "nie", "immer", "falsch", "richtig", "nötig", "im", "für", "von"];

fn words(line: &str) -> Vec<Word<'_>> {
    let mut out: Vec<Word> = Vec::new();
    let mut at = 0;
    for piece in line.split_inclusive(|c: char| c.is_whitespace() || matches!(c, ':' | '=')) {
        let start = at;
        at += piece.len();
        let raw = piece.trim_end();
        let bare = raw.trim_matches(|c: char| ".,;:=!?\"'()“”„«»`".contains(c));
        let points = raw.ends_with([':', '=']);
        if bare.is_empty() {
            if let Some(last) = out.last_mut() {
                last.points |= points;
            }
            continue;
        }
        let from = start + piece.find(bare).unwrap_or(0);
        out.push(Word { bare, at: from, low: bare.to_lowercase(), points, stops: raw.ends_with(['.', ',', ';', '!', '?', ')']) });
    }
    out
}

/// From `i` on stands a number of three digits or more, perhaps in groups, or
/// a mix of letters and digits. Gives where it ends.
fn value(words: &[Word], i: usize) -> Option<usize> {
    let word = words.get(i)?;
    let plain = |w: &Word| w.digits() > 0 && w.bare.chars().all(|c| c.is_ascii_digit() || matches!(c, '-' | '#' | '*'));
    if !plain(word) {
        let mixed = word.digits() >= 2 && word.bare.chars().count() >= 4 && word.bare.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '#' | '*' | '_'));
        return mixed.then_some(i + 1);
    }
    let mut end = i + 1;
    while !words[end - 1].stops && words.get(end).is_some_and(plain) {
        end += 1;
    }
    (words[i..end].iter().map(Word::digits).sum::<usize>() >= 3).then_some(end)
}

/// The same, and it is the code itself and no count of something.
fn code_at(words: &[Word], i: usize) -> Option<usize> {
    let mut end = value(words, i)?;
    while words.get(end).is_some_and(|w| w.is(AND)) {
        match value(words, end + 1) {
            Some(next) => end = next,
            None => return Some(end),
        }
    }
    let counts = !words[end - 1].stops && words.get(end).is_some_and(|w| !w.is(GOES_ON) && w.bare.starts_with(char::is_alphabetic));
    (!counts).then_some(end)
}

fn is_password(words: &[Word], i: usize) -> bool {
    PASSWORDS.iter().any(|p| words[i].low.contains(p)) || i >= 2 && words[i].low == "passe" && words[i - 2].low == "mot"
}

fn is_code(words: &[Word], i: usize) -> bool {
    let word = &words[i];
    let before = i.checked_sub(1).map_or("", |b| words[b].low.as_str());
    if word.is(&["pin", "puk"]) {
        // "Pin it to 2024" is something else.
        return word.bare.chars().all(char::is_uppercase) || ["the", "my", "our", "your", "a", "die", "meine", "unsere", "mein", "le", "mon", "el", "mi", "la"].contains(&before);
    }
    if word.is(&["combination", "kombination", "geheimzahl", "código", "codigo", "codice", "kod", "код"]) {
        return true;
    }
    let Some(front) = word.low.strip_suffix("codes").or_else(|| word.low.strip_suffix("code")) else { return false };
    let front = front.trim_end_matches('-');
    // `Status { code: 400 }` and `matches!(code, 408)` are lines of a program.
    let front = if front.is_empty() { before } else { front };
    let ended = before == "with" && words[..i].iter().any(|w| w.is(&["exit", "exits", "exited", "ended", "failed", "fails", "error", "crashed", "returned", "stopped"]));
    !ended && front.chars().all(|c| c.is_alphabetic() || c == '-') && !PUBLIC.contains(&front)
}

fn found(words: &[Word]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    for i in 0..words.len() {
        let password = is_password(words, i);
        if !password && !is_code(words, i) {
            continue;
        }
        if password && words[i].digits() > 0 {
            out.push(words[i].at..words[i].end());
        }
        // A password may be any word: after "to" it is one only with a digit.
        let digit = |n: usize| (password && words.get(n).is_some_and(|w| w.digits() > 0)).then_some(n + 1);
        if let Some(end) = code_at(words, i + 1).or_else(|| digit(i + 1)).filter(|_| !words[i].stops) {
            out.push(words[i + 1].at..words[end - 1].end());
        }
        // Any word may be a password, but "a password is typed" gives none.
        let certain = words[i].points || i == 0 || words[i - 1].is(THE) || words[i].low == "passe";
        // "… is 4417", over all that says what it is for.
        for link in i..words.len() {
            // A colon after a comma belongs to something else.
            let points = words[link].points && !words[i..link].iter().any(|w| w.stops);
            // "Is the code for the door still 4417?"
            let asks = link > i && words[0].is(LINKS) && words[link].is(FILLERS);
            if !(points || asks || link > i && words[link].is(LINKS)) {
                continue;
            }
            let from = (link + 1..words.len()).find(|n| !words[*n].is(FILLERS)).unwrap_or(words.len());
            let end = match words.get(from) {
                Some(first) if password && certain && !asks && !words[i].low.ends_with('s') && !first.is(NONE) && !words[link].is(&["to", "auf"]) => Some(words.len()),
                _ => code_at(words, from).or_else(|| digit(from)),
            };
            if let Some(end) = end {
                out.push(words[from].at..words[end - 1].end());
                break;
            }
        }
        // "4417 is the code for the door".
        for link in (i.saturating_sub(4)..i).filter(|k| words[*k].is(LINKS)) {
            if let Some(from) = (0..link).find(|s| value(words, *s) == Some(link)) {
                out.push(words[from].at..words[link - 1].end());
            }
        }
    }
    // "4417 opens the door".
    if let Some(end) = value(words, 0).filter(|end| words[0].digits() == words[0].bare.len() && words.get(*end).is_some_and(|w| w.is(OPENS)) && words.len() > end + 1) {
        out.push(words[0].at..words[end - 1].end());
    }
    out
}

/// The sentence before names a code and does not say it; this one does.
fn said_after(words: &[Word]) -> Option<Range<usize>> {
    let from = match words.first()? {
        first if first.is(THEY_ARE) => 1,
        first if first.is(THEY) && words.get(1).is_some_and(|w| w.is(LINKS)) => 2,
        _ => return value(words, 0).filter(|end| *end == words.len()).map(|end| words[0].at..words[end - 1].end()),
    };
    let from = (from..words.len()).find(|n| !words[*n].is(FILLERS))?;
    code_at(words, from).map(|end| words[from].at..words[end - 1].end())
}

fn ranges(text: &str) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut at = 0;
    let mut named = false;
    for line in text.split_inclusive('\n') {
        let all = words(line);
        // A sentence at a time: a number in the next one is another matter.
        for sentence in all.split_inclusive(|w| line[w.end()..].starts_with(['.', '!', '?', ';'])) {
            let mut here = found(sentence);
            if named && here.is_empty() {
                here.extend(said_after(sentence));
            }
            named = here.is_empty() && (0..sentence.len()).any(|i| is_password(sentence, i) || is_code(sentence, i));
            out.extend(here.into_iter().map(|r| at + r.start..at + r.end));
        }
        at += line.len();
    }
    // Taken out already.
    out.retain(|r| !(text[..r.start].ends_with('(') && text[r.start..].starts_with(LEFT_OUT.trim_matches(['(', ')']))));
    out.sort_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
    out
}

/// The codes and passwords somebody says in `text`. The stand-in of a key is
/// none: it gives nothing away.
pub fn said_in(text: &str) -> Vec<String> {
    ranges(text).into_iter().map(|r| text[r].to_string()).filter(|code| !code.contains("‹secret:")).collect()
}

/// Whether `code` stands in `text` as a word of its own, whatever is said of it.
pub fn stands_in(text: &str, code: &str) -> bool {
    let part = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    !code.is_empty() && text.match_indices(code).any(|(at, _)| !part(text[..at].chars().next_back()) && !part(text[at + code.len()..].chars().next()))
}

/// `text` without the codes and passwords somebody says in it.
pub fn without(text: &str) -> Cow<'_, str> {
    let ranges = ranges(text);
    if ranges.is_empty() {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    for range in ranges {
        if range.start >= done {
            out.push_str(&text[done..range.start]);
            out.push_str(LEFT_OUT);
        }
        done = done.max(range.end);
    }
    out.push_str(&text[done..]);
    Cow::Owned(out)
}

/// `text` as another chat may have it without asking: no code, no password
/// and no key.
pub fn for_another_chat(text: &str) -> Cow<'_, str> {
    match without(text) {
        Cow::Borrowed(text) => crate::security::secrets::redact(text),
        Cow::Owned(text) => Cow::Owned(crate::security::secrets::redact(&text).into_owned()),
    }
}

/// The same for a `piece` of `whole`: the words that give a code away may
/// stand in another piece.
pub fn piece_for_another_chat(piece: &str, whole: &str) -> String {
    let piece = ranges(whole).into_iter().fold(piece.to_string(), |piece, r| piece.replace(&whole[r], LEFT_OUT));
    for_another_chat(&piece).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_or_a_password_said_in_a_sentence_is_left_out() {
        for (said, left) in [
            ("The code for the door is 4417. Berta is the big pump.", "The code for the door is (left out). Berta is the big pump."),
            ("the alarm code: 44 17 and then the hash", "the alarm code: (left out) and then the hash"),
            ("My PIN is now 0815, do not tell anybody.", "My PIN is now (left out), do not tell anybody."),
            ("4417 is the code for the cellar.", "(left out) is the code for the cellar."),
            ("Die Türcodes sind neu. Der Türcode lautet 4417.", "Die Türcodes sind neu. Der Türcode lautet (left out)."),
            ("The codes are 4417 and 4418.", "The codes are (left out)."),
            ("The password for the mail is correct horse battery.", "The password for the mail is (left out)."),
            ("password: hunter2\nThe list is for Monday.", "password: (left out)\nThe list is for Monday."),
            ("Le mot de passe est soleil", "Le mot de passe est (left out)"),
            ("Set the password to hunter2, then send it to Kim", "Set the password to (left out), then send it to Kim"),
            ("You get in with code 4417.", "You get in with code (left out)."),
            ("4417 opens the door to the cellar.", "(left out) opens the door to the cellar."),
            ("The door has a code. It's 4417.", "The door has a code. It's (left out)."),
            ("Das Tor hat einen Code. Es ist jetzt 0815.", "Das Tor hat einen Code. Es ist jetzt (left out)."),
            ("You need the PIN for it. 2580.", "You need the PIN for it. (left out)."),
            ("Change the code to 5521 please", "Change the code to (left out) please"),
            ("Is the code for the shop door still 4417?", "Is the code for the shop door still (left out)?"),
        ] {
            assert_eq!(without(said), left);
            assert_eq!(without(left), left, "once is enough");
        }
        for says_none in ["Is the password still valid?", "Is the code still slow?", "Is the code in line 408 still there?"] {
            assert_eq!(without(says_none), says_none);
        }
        assert!(stands_in("type 4417, then the hash", "4417") && !stands_in("part 44170", "4417") && !stands_in("x4417", "4417"));
        assert_eq!(piece_for_another_chat("4417. Berta", "The code for the door is 4417. Berta"), "(left out). Berta");
    }

    /// Every way by which words go from one chat to the next by themselves.
    /// A new one belongs here too.
    #[test]
    fn no_way_hands_a_code_a_password_or_a_key_to_another_chat() {
        use super::super::{asked, consolidate, episodes, heard, methods, pointers, recall, SessionMemory, Trust};
        use crate::provider::{Block, Message};
        use serde_json::json;
        let key = crate::security::secrets::unique("AKIAWAYS");
        crate::security::secrets::register("WAYS_KEY", &key, "environment").unwrap();
        let said = format!("The code for the cellar door is 4417-9026. The password for the pump is correct horse battery. The key is {key}. The cellar pump is called Berta.");
        let dir = tempfile::tempdir().unwrap();
        let first = crate::tools::tests::test_context(dir.path());
        let mut second = crate::tools::tests::test_context(dir.path());
        second.session_id = "two".into();
        second.session_dir = dir.path().join("two");
        let root = super::super::project_root(dir.path());
        let mem = SessionMemory::default();
        let ask = "Paint the sign for the cellar pump in blue";
        let mut ways: Vec<(&str, String)> = Vec::new();

        heard::hear(dir.path(), "one", &said);
        ways.push(("the last messages", heard::waiting(dir.path(), "two").unwrap()));

        let event = |kind: &str, text: &str, data: serde_json::Value| {
            let mut event = episodes::Event::new(kind, text);
            event.data = data;
            event
        };
        episodes::append_at(&root, "one", &mem, event("user", ask, json!({"followup": false})));
        episodes::append_at(&root, "one", &mem, event("user", &said, json!({"followup": true})));
        ways.push(("what matches a request", pointers::for_prompt(&second, "what is the cellar pump called").unwrap()));
        ways.push(("a side question", pointers::for_side(dir.path(), &second.config_dir, "what is the cellar pump called", false)));
        ways.push(("a helper's briefing", pointers::for_brief(&second, dir.path(), "Find out what the cellar pump is called", false).unwrap()));
        ways.push(("what they had to add last time", asked::before(&root, "two", &mem, &[], &|_| false, ask, false, false).unwrap()));
        ways.push(("what is learned from the log", consolidate::excerpt(&event("user", &said, json!({})))));

        let step = |n: usize| {
            let id = n.to_string();
            let call = Block::ToolUse { id: id.clone(), name: "Write".into(), input: json!({"file_path": format!("/x/{n}.md"), "content": "…"}) };
            let reply = Message { role: "assistant".into(), content: vec![Block::Text { text: said.clone() }, call], said: None };
            [reply, Message::user_blocks(vec![Block::ToolResult { tool_use_id: id, content: "ok".into(), is_error: false }])]
        };
        let work: Vec<Message> = (1..9).flat_map(step).collect();
        let request = format!("{ask}. {said}");
        let mut way = methods::Way::default();
        way.add(&work);
        let turn = methods::Turn { request: &request, way: &way, unfinished: false, proof: vec![said.clone()], seconds: 9, model: "m", trust: Trust::Trusted };
        ways.push(("how similar work went", methods::block(&methods::keep(&dir.path().join("methods"), &turn).unwrap())));

        let error = "error: libpump.so: cannot open shared object file";
        let sig = recall::signature(error).unwrap();
        let failed = episodes::append_at(&root, "one", &mem, event("command", error, json!({"sig": sig.hash, "sig_text": sig.text}))).unwrap();
        let command = format!("open --key {key} # the code for the door is 4417-9026");
        episodes::append_at(&root, "one", &mem, event("fail_to_pass", "it passed", json!({"failed": failed, "passed": "one-9", "command": command})));
        ways.push(("what helped against an error", recall::recall_line(&root, &sig, 0.8, Vec::new()).unwrap()));

        // What Meccha itself writes into a brain, and what another chat is told of it.
        let notes = crate::in_view::Kept { notes: (1..9).map(|n| (n, format!("{n}. {said}"))).collect(), ..Default::default() };
        crate::brain::facts::take_notes(&first, &notes, &said);
        crate::brain::tool::reported(&first, "one-sub-1", &said, &said);
        let brain = first.state.brain.path().unwrap();
        ways.push(("the brain", std::fs::read_to_string(brain).unwrap()));
        ways.push(("the names of earlier brains", crate::brain::tool::state_lines(&second, &Default::default(), "")));

        for (way, text) in &ways {
            for secret in ["4417-9026", "horse", key.as_str()] {
                assert!(!text.contains(secret), "{way} hands on {secret}: {text}");
            }
        }
        // The rest goes along: a way that hands on nothing proves nothing.
        for way in ["the last messages", "what matches a request", "a side question", "a helper's briefing", "what they had to add last time", "what is learned from the log", "how similar work went", "the brain"] {
            assert!(ways.iter().any(|(name, text)| *name == way && text.contains("Berta")), "{way}");
        }
    }

    #[test]
    fn what_only_looks_like_one_stays() {
        for said in [
            "Berta is our name for the big pump in the cellar, number P-7731.",
            "The code is 3000 lines long.",
            "The exit code is 137, and the error code 404 is fine.",
            "Our postcode is 90210.",
            "Never print the password in the logs.",
            "The password is wrong.",
            "Send the passwords to Kim.",
            "Write the code in two files. Use port 8080.",
            "Pin the version to 2024.",
            "It is for passwords, 2FA and the like.",
            "It shows the code as a diff, with width=820.",
            "Passwords are hashed with argon2, and a password inside an address is hidden.",
            "A password or a line that a program waits for stays open: only you have it.",
            "return Status { code: 400, body: None }",
            "matches!(code, 408 | 409) || code >= 500",
            "{\"code\": 404, \"message\": \"not found\"}",
            "Look at the code. It is 300 lines and does too much.",
            "What does the error code mean? It is 404.",
            "Fix the code. It took 300 ms before.",
            "Our postcode is 90210. It is 1200 people strong.",
            "The shop 365 opens at nine.",
            "The build exited with code 137.",
            "If code is 401, ask for the key again.",
            "I always want metric units, by the way.",
        ] {
            assert!(matches!(without(said), Cow::Borrowed(_)), "{said}: {}", without(said));
        }
    }
}
