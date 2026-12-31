//! What a command says, as Markdown for a proportional font: headings,
//! sentences, lists, tables, and code or a program's output in fences. The
//! printing helpers of `interactive::views` write here in a live session,
//! from the same facts they draw in the terminal: nothing is read back out
//! of a finished drawing.

use super::{emit, lock, RUNNING};
use crate::theme::glyph;
use serde_json::{json, Value};

/// A text on one line, whatever it holds, as itself and never as Markdown.
pub(crate) fn line(text: &str) -> String {
    let text = crate::input::strip_terminal_sequences(text);
    escaped(&text.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// The same with its lines and paragraphs kept.
pub(crate) fn words(text: &str) -> String {
    let text = crate::input::strip_terminal_sequences(text);
    let mut out = String::new();
    let mut gap = false;
    for row in text.lines().map(|row| row.split_whitespace().collect::<Vec<_>>().join(" ")) {
        if row.is_empty() {
            gap = !out.is_empty();
            continue;
        }
        if gap {
            out.push_str("\n\n");
        } else if !out.is_empty() {
            out.push_str("\\\n");
        }
        gap = false;
        out.push_str(&escaped(&row));
    }
    out
}

/// One line without anything Markdown would take for its own.
fn escaped(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let digits = chars.iter().take_while(|c| c.is_ascii_digit()).count();
    let ends = |at: usize| chars.get(at).is_none_or(|c| *c == ' ');
    let mut out = String::with_capacity(text.len() + 8);
    for (at, &c) in chars.iter().enumerate() {
        let inside = |at: usize| chars.get(at).is_some_and(|c| c.is_alphanumeric());
        let own = match c {
            '\\' | '`' | '*' | '[' | ']' | '<' | '|' | '~' => true,
            // A name like `max_tokens` and an address stay as they are.
            '_' => !(at > 0 && inside(at - 1) && inside(at + 1)),
            '&' => {
                let name = chars[at + 1..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == '#').count();
                name > 0 && chars.get(at + 1 + name) == Some(&';')
            }
            '#' | '>' => at == 0,
            '-' | '+' | '=' => at == 0 && (ends(1) || chars[1] == c),
            '.' | ')' => digits > 0 && digits < 10 && at == digits && ends(at + 1),
            _ => false,
        };
        if own {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Code, or what a program printed, exactly as it is.
pub(crate) fn code(language: &str, text: &str) -> String {
    let text = meccha_stage::clean::clean(text);
    let longest = text.lines().map(|row| row.trim_start().chars().take_while(|c| *c == '`').count()).max().unwrap_or(0);
    let fence = "`".repeat((longest + 1).max(3));
    format!("{fence}{language}\n{}\n{fence}", text.trim_matches('\n').trim_end())
}

/// One block of Markdown: of the command that runs, or, when none does, a
/// notice in plain words.
pub(crate) fn say(markdown: &str) {
    let markdown = markdown.trim_matches('\n').trim_end();
    if markdown.is_empty() {
        return;
    }
    let id = lock(&RUNNING).as_ref().and_then(|running| running.id.clone());
    match id {
        Some(id) => emit(json!({"type": "output", "id": id, "markdown": format!("{}\n\n", super::keys_as_commands(markdown)), "done": false})),
        None => super::notice(&plain(markdown)),
    }
}

/// The facts behind what the command that runs says, for a program that
/// lays them out itself.
pub(crate) fn data(kind: &str, mut facts: Value) {
    let id = lock(&RUNNING).as_ref().and_then(|running| running.id.clone());
    if let Some(id) = id {
        facts["kind"] = json!(kind);
        emit(json!({"type": "output", "id": id, "markdown": "", "data": facts, "done": false}));
    }
}

/// A short name for something without one, to say in a command line. It is
/// another as soon as the thing is, so an old button acts on nothing else.
pub(crate) fn id(of: &[&str]) -> String {
    crate::memory::content_hash(of.join("\n").as_bytes()).chars().filter(char::is_ascii_hexdigit).take(6).collect()
}

/// Something that can be done about a row: what a button would say, and the
/// command line that does it.
pub(crate) fn action(label: &str, line: impl Into<String>) -> Value {
    json!({"label": label, "line": line.into()})
}

pub(crate) fn note(text: &str) {
    say(&words(text));
}

pub(crate) fn heading(title: &str, about: &str) {
    let mut out = format!("## {}", line(title));
    let about = words(about);
    if !about.is_empty() {
        out.push_str(&format!("\n\n{about}"));
    }
    say(&out);
}

/// `- **key:** value`; a row without a key says more about the one before.
pub(crate) fn facts<K: AsRef<str>>(rows: &[(K, String)]) {
    let mut out = String::new();
    for (key, value) in rows {
        let (key, value) = (line(key.as_ref()), line(value));
        match (key.is_empty(), value.is_empty()) {
            (_, true) if key.is_empty() => {}
            (_, true) => out.push_str(&format!("- **{key}**\n")),
            (true, _) => out.push_str(&format!("  - {value}\n")),
            _ => out.push_str(&format!("- **{key}:** {value}\n")),
        }
    }
    say(&out);
}

/// `- **name** — what it is`. A mark that says how something went stays; a
/// dot only draws the eye.
pub(crate) fn items(rows: &[(String, String, String)]) {
    let mut out = String::new();
    for (mark, name, about) in rows {
        let (mark, name, about) = (line(mark), line(name), line(about));
        let mark = if [glyph::CHECK, glyph::CROSS, glyph::WARN].contains(&mark.as_str()) { format!("{mark} ") } else { String::new() };
        out.push_str(&match (name.is_empty(), about.is_empty()) {
            (true, _) => format!("- {mark}{about}\n"),
            (_, true) => format!("- {mark}**{name}**\n"),
            _ => format!("- {mark}**{name}** — {about}\n"),
        });
    }
    say(&out);
}

/// A real table. The cells are texts, not Markdown.
pub(crate) fn table(head: &[&str], rows: &[Vec<String>]) {
    if rows.is_empty() {
        return;
    }
    let row = |cells: Vec<String>| format!("| {} |\n", cells.join(" | "));
    let mut out = row(head.iter().map(|cell| line(cell)).collect());
    out.push_str(&row(head.iter().map(|_| "---".to_string()).collect()));
    for cells in rows {
        out.push_str(&row(cells.iter().map(|cell| line(cell)).collect()));
    }
    say(&out);
}

/// A plain text of sections (`Verified:`, then `- …` lines), as reports and
/// the memory are kept. `markdown`: whoever wrote the lines wrote Markdown.
pub(crate) fn prose(text: &str, markdown: bool) {
    say(&sections(text, markdown));
}

fn sections(text: &str, markdown: bool) -> String {
    let shown = |text: &str| if markdown { crate::input::strip_terminal_sequences(text).trim().to_string() } else { line(text) };
    let mut out = String::new();
    // What the line before was: lists and paragraphs have a gap between them.
    let mut listed = false;
    let mut fence: Option<&str> = None;
    for row in text.lines() {
        let plain = row.trim();
        let ticks = plain.chars().take_while(|c| *c == '`').count();
        if markdown && (fence.is_some() || ticks >= 3) {
            out.push_str(&format!("{}{}\n", if fence.is_none() { "\n" } else { "" }, crate::input::strip_terminal_sequences(row)));
            if fence.is_none() {
                fence = Some(&plain[..ticks]);
            } else if fence == Some(plain) {
                fence = None;
                out.push('\n');
            }
            listed = false;
            continue;
        }
        let title = plain.trim_start_matches('#');
        let section = plain.ends_with(':') && !row.starts_with(['-', ' ', '>']);
        if plain.is_empty() {
            continue;
        }
        if title.len() < plain.len() && title.starts_with(' ') || section {
            out.push_str(&format!("\n### {}\n\n", shown(title.trim().trim_end_matches(':'))));
            listed = false;
        } else if let Some(item) = plain.strip_prefix("- ") {
            let deep = if row.starts_with(' ') && listed { "  " } else { "" };
            out.push_str(&format!("{deep}- {}\n", shown(item)));
            listed = true;
        } else if row.starts_with(' ') && listed {
            out.push_str(&format!("  {}\n", shown(plain)));
        } else {
            let (mark, rest) = plain.strip_prefix('>').map_or(("", plain), |rest| ("> ", rest));
            out.push_str(&format!("{}{mark}{}\n\n", if listed { "\n" } else { "" }, shown(rest)));
            listed = false;
        }
    }
    out
}

/// `✓ text`, `✗ text`, `⚠ text`, with what to do next after it.
pub(crate) fn status(mark: &str, text: &str, hint: &str) {
    let hint = words(hint);
    let hint = if hint.is_empty() { hint } else { format!(" · {hint}") };
    say(&format!("{mark} {}{hint}", words(text)));
}

/// Markdown of ours as the words it stands for.
fn plain(markdown: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut fence: Option<&str> = None;
    for row in markdown.lines() {
        if let Some(open) = fence {
            match row == open {
                true => fence = None,
                false => out.push(row.to_string()),
            }
            continue;
        }
        let ticks = row.chars().take_while(|c| *c == '`').count();
        if ticks >= 3 {
            fence = Some(&row[..ticks]);
            continue;
        }
        let row = row.strip_prefix("## ").unwrap_or(row);
        let row = row.strip_suffix('\\').filter(|before| !before.ends_with('\\')).unwrap_or(row);
        let mut text = String::new();
        let mut chars = row.chars().peekable();
        while let Some(c) = chars.next() {
            match (c, chars.peek()) {
                ('\\', Some(next)) if next.is_ascii_punctuation() => text.extend(chars.next()),
                ('*', Some('*')) => {
                    chars.next();
                }
                _ => text.push(c),
            }
        }
        out.push(text);
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_stays_itself() {
        for (text, markdown) in [
            ("Kept · ~/.meccha/config.json", "Kept · \\~/.meccha/config.json"),
            ("max_tokens and _this_ or *that*", "max_tokens and \\_this\\_ or \\*that\\*"),
            ("\x1b[1m# not a heading\x1b[0m", "\\# not a heading"),
            ("- no item", "\\- no item"),
            ("-5 degrees", "-5 degrees"),
            ("1. no list", "1\\. no list"),
            ("1.5 GB", "1.5 GB"),
            ("a <b> | c [d](e)", "a \\<b> \\| c \\[d\\](e)"),
            ("https://h/x?a=1&b=2 &amp; co", "https://h/x?a=1&b=2 \\&amp; co"),
            ("one\n   two\n\n\nthree", "one\\\ntwo\n\nthree"),
        ] {
            assert_eq!(words(text), markdown, "{text:?}");
        }
        assert_eq!(line("a\n  b\t c"), "a b c");
        for text in ["- a *b* [c] \\ d", "Left x_1 alone · 3) y\nand `this`"] {
            assert_eq!(plain(&words(text)), text);
        }
        assert_eq!(plain("## Title\n\n- **key:** value\n```sh\nls **\n```"), "Title\n\n- key: value\nls **");
    }

    #[test]
    fn sections_of_a_plain_text_are_headings_and_lists() {
        let text = "Report · done\nVerified:\n- C1 *fast*\n  seen twice\nLast: a_b";
        assert_eq!(sections("Use:\n```sh\n  ls *\n```\nthen", true), "\n### Use\n\n\n```sh\n  ls *\n```\n\nthen\n\n");
        assert_eq!(sections(text, false), "Report · done\n\n\n### Verified\n\n- C1 \\*fast\\*\n  seen twice\n\nLast: a_b\n\n");
    }

    #[test]
    fn a_fence_holds_whatever_is_in_it() {
        assert_eq!(code("sh", "\nls\n\n"), "```sh\nls\n```");
        assert_eq!(code("", "a\n````\nb"), "`````\na\n````\nb\n`````");
        assert_eq!(code("", "\x1b[31mred\x1b[0m"), "```\nred\n```");
    }
}
