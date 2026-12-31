//! Names, paths and signs as a person says them.

/// Endings that make a word with a dot in it the name of a file or a site.
const ENDINGS: &str = " rs js mjs cjs ts jsx tsx py rb go java kt swift c h cc cpp hpp cs php sql html htm xml svg css scss json jsonl yaml yml toml \
    ini cfg conf env lock log md txt csv tsv pdf doc docx xls xlsx ppt pptx odt png jpg jpeg gif webp ico bmp mp3 wav ogg flac mp4 mkv webm mov \
    zip tar gz xz zst 7z rar exe msi dll so dylib app dmg deb rpm sh bash ps1 bat cmd vue svelte wasm onnx gguf bin dat db sqlite \
    com org net io dev ai gov edu eu de fr it es pt nl pl uk us jp cn kr vn gr info ";

/// Prose, with the paths, addresses and signs in it.
pub fn prose(text: &str, dot: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut words = text.split_inclusive(char::is_whitespace).peekable();
    while let Some(word) = words.next() {
        let bare = word.trim_end_matches(char::is_whitespace);
        let space = &word[bare.len()..];
        if bare == "*" && ends_in_digit(out.trim_end()) && words.peek().is_some_and(|next| begins_with_digit(next)) {
            out.push('×');
            out.push_str(space);
            continue;
        }
        // The signs around a word stay where they are.
        let around = |c: char| "()[]{}<>\"'“”„‘’«»,;:!?…。，、".contains(c);
        let core = bare.trim_start_matches(around).trim_end_matches(|c| c == '.' || around(c));
        let Some(at) = bare.find(core).filter(|_| !core.is_empty()) else {
            out.push_str(&signs(bare));
            out.push_str(space);
            continue;
        };
        out.push_str(&signs(&bare[..at]));
        out.push_str(&name(core, dot).unwrap_or_else(|| signs(core)));
        out.push_str(&signs(&bare[at + core.len()..]));
        out.push_str(space);
    }
    out
}

/// Something shown as code: a name, a file, a command.
pub fn code(text: &str, dot: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let core = word.trim_matches(|c: char| "()[]{}<>\"'`,;:!?$@&|*^%#=+~".contains(c)).trim_end_matches('.').trim_start_matches("--").trim_start_matches('-');
        if core.is_empty() {
            continue;
        }
        out.push(name(core, dot).unwrap_or_else(|| parts(core, dot)));
    }
    // A long command: what it begins with is enough to know it by.
    if text.chars().count() > super::SHORT * 2 {
        out.truncate(6);
    }
    out.join(" ")
}

/// A word that is no word: an address, a path, a file, a number of a commit.
fn name(word: &str, dot: &str) -> Option<String> {
    if let Some((_, rest)) = word.split_once("://").filter(|(scheme, _)| scheme.chars().all(|c| c.is_ascii_alphabetic())) {
        let host = rest.split(['/', '?', '#', ':']).next().unwrap_or("");
        return Some(file(host.trim_start_matches("www."), dot));
    }
    let path = word.trim_end_matches(['/', '\\']);
    let last = path.rsplit(['/', '\\']).next().unwrap_or("");
    let rooted = ["/", "./", "../", "~/", "~\\", ".\\", "..\\"].iter().any(|r| path.starts_with(r)) && path.len() > 1 || path.get(1..3) == Some(":\\") || path.get(1..3) == Some(":/");
    // The line behind a file is a number to look up, not to hear.
    let bare = last.split(':').next().unwrap_or("");
    if last.len() < path.len() && !bare.is_empty() && (rooted || is_file(bare)) {
        return Some(if is_file(bare) { file(bare, dot) } else { parts(bare, dot) });
    }
    if is_file(bare) && !bare.is_empty() {
        return Some(file(bare, dot));
    }
    let hash = word.split('-').next().unwrap_or("");
    let hex = hash.len() >= 7 && hash.chars().all(|c| c.is_ascii_hexdigit()) && hash.chars().any(|c| c.is_ascii_digit()) && hash.chars().any(|c| c.is_ascii_alphabetic());
    let rest = word[hash.len()..].chars().all(|c| c == '-' || c.is_ascii_hexdigit());
    (hex && rest).then(|| hash.chars().take(4).map(|c| c.to_uppercase().to_string()).collect::<Vec<_>>().join(" "))
}

fn is_file(word: &str) -> bool {
    let Some((stem, ending)) = word.rsplit_once('.') else { return false };
    // ".env" is one too.
    let named = stem.is_empty() || stem.chars().any(char::is_alphabetic);
    named && !ending.is_empty() && !stem.contains("..") && ENDINGS.contains(&format!(" {} ", ending.to_lowercase()))
}

fn file(word: &str, dot: &str) -> String {
    let said: Vec<String> = word.split('.').filter(|p| !p.is_empty()).enumerate().map(|(n, p)| if n > 0 { ending(p) } else { parts(p, dot) }).collect();
    let said = said.join(&format!(" {dot} "));
    if word.starts_with('.') { format!("{dot} {said}") } else { said }
}

/// "json" is a word, "rs" are two letters.
fn ending(part: &str) -> String {
    let letters = part.len() <= 4 && part.chars().all(|c| c.is_ascii_alphabetic()) && !part.contains(['a', 'e', 'i', 'o', 'u', 'y']);
    if letters {
        part.chars().map(|c| c.to_ascii_uppercase().to_string()).collect::<Vec<_>>().join(" ")
    } else {
        parts(part, "")
    }
}

/// `getUserName`, `MAX_RETRIES`, `no-persist`, `std::fs::read` as words.
fn parts(word: &str, dot: &str) -> String {
    let chars: Vec<char> = word.chars().collect();
    let mut out = String::new();
    for (n, c) in chars.iter().enumerate() {
        let before = n.checked_sub(1).map(|b| chars[b]);
        let next = chars.get(n + 1);
        let digits = before.is_some_and(|b| b.is_ascii_digit()) && next.is_some_and(char::is_ascii_digit);
        if c.is_alphanumeric() {
            let hump = c.is_uppercase() && (before.is_some_and(char::is_lowercase) || before.is_some_and(char::is_uppercase) && next.is_some_and(|n| n.is_lowercase()));
            if hump {
                out.push(' ');
            }
            out.push(*c);
        } else if ".,:%".contains(*c) && digits || "'’%".contains(*c) {
            out.push(*c);
        } else if *c == '.' && before.is_some_and(char::is_alphanumeric) && next.is_some_and(|n| n.is_alphanumeric()) && !dot.is_empty() {
            out.push_str(&format!(" {dot} "));
        } else {
            out.push(' ');
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn ends_in_digit(text: &str) -> bool {
    text.ends_with(|c: char| c.is_ascii_digit())
}

fn begins_with_digit(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_digit())
}

/// Signs that are seen and not said. Between two numbers a star is said.
fn signs(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '→' | '⇒' | '←' | '↔' | '—' | '–' | '|' => out.push(','),
            '_' => out.push(' '),
            '~' | '#' if chars.peek().is_some_and(char::is_ascii_digit) => out.push(c),
            '*' if ends_in_digit(&out) && chars.peek().is_some_and(char::is_ascii_digit) => out.push_str(" × "),
            '*' | '`' | '~' | '#' | '•' | '·' => {}
            // Pictures, and what holds them together.
            '\u{2190}'..='\u{21ff}' | '\u{2300}'..='\u{23ff}' | '\u{2500}'..='\u{27bf}' | '\u{2b00}'..='\u{2bff}' | '\u{fe0f}' | '\u{200d}' | '\u{1f000}'..='\u{1faff}' => {}
            _ => out.push(c),
        }
    }
    out
}
