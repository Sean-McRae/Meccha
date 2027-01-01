//! What a summary tells, by its sections. Each is asked for with a number, as
//! a number stays when a model puts its headings into other words or another
//! language. What stands under no heading that was asked for is not lost
//! either: it is remembered apart (`loose`), and becomes a note when a later
//! summary no longer says it.

use crate::compaction::words_of;
use std::collections::HashSet;

/// How the sections are asked for, and what their headings are known by.
pub const SECTIONS: [(&str, &[&str]); 9] = [
    ("Goal", &["goal", "objective"]),
    ("Current state", &["current", "state", "status", "progress"]),
    ("Key findings and evidence", &["finding", "evidence", "learned"]),
    ("Decisions", &["decision", "decided"]),
    ("Files/artifacts", &["file", "artifact"]),
    ("Verification", &["verif"]),
    ("Tried and failed", &["tried", "failed", "dead end"]),
    ("Open issues/blockers", &["open", "issue", "blocker", "question", "pending"]),
    ("Next steps", &["next"]),
];
/// Where a heading has words of several, the one that changes soonest counts:
/// what is open is no decision yet.
const SOONEST: [usize; 9] = [9, 8, 7, 3, 4, 6, 5, 2, 1];
/// Opens a note that an earlier summary told under no heading asked for.
pub const LOOSE: &str = "(an earlier summary) ";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Told {
    /// The summary without the lines that are kept word for word.
    pub rest: String,
    /// What was found out and decided, a line each.
    pub learned: Vec<String>,
    /// What did not work.
    pub failed: Vec<String>,
    /// What stands under no heading that was asked for. It is in `rest` too.
    pub loose: Vec<String>,
}

impl Told {
    /// Where the lines of a section go that are kept word for word.
    fn list(&mut self, section: Option<usize>) -> Option<&mut Vec<String>> {
        match section {
            Some(3 | 4) => Some(&mut self.learned),
            Some(7) => Some(&mut self.failed),
            _ => None,
        }
    }
}

/// `1 Goal, 2 Current state, …`
pub fn asked_for() -> String {
    SECTIONS.iter().enumerate().map(|(i, (name, _))| format!("{} {name}", i + 1)).collect::<Vec<_>>().join(", ")
}

/// Whether the lines of a section are kept word for word.
fn keeps(section: Option<usize>) -> bool {
    matches!(section, Some(3 | 4 | 7))
}

/// A heading: how deep it stands, and which section it opens, if one that was
/// asked for: by its name, and by its number. `### **3. Was ich weiß:**`
fn heading(line: &str) -> Option<(usize, Option<usize>, Option<usize>)> {
    let line = line.trim();
    let depth = line.chars().take_while(|c| *c == '#').count();
    let bold = line.starts_with("**") && line.trim_end_matches(':').ends_with("**");
    let text = line.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    // `3D models` has no number in front.
    let digits = if text[digits..].starts_with(char::is_alphabetic) { 0 } else { digits };
    let number = text[..digits].parse::<usize>().ok().filter(|n| (1..=SECTIONS.len()).contains(n));
    let name = text[digits..].trim_start_matches(|c: char| !c.is_alphanumeric());
    let begins = |stem: &str| name.match_indices(stem).any(|(at, _)| !name[..at].ends_with(char::is_alphanumeric));
    let named = SOONEST.into_iter().find(|n| SECTIONS[n - 1].1.iter().any(|stem| begins(stem)));
    if depth > 0 || bold {
        return Some((if depth > 0 { depth } else { 7 }, named, number));
    }
    // `Key findings:` with no mark at all.
    let plain = line.ends_with(':') && !line.starts_with(['-', '*', '•']) && name.split_whitespace().count() <= 5;
    named.filter(|_| plain).map(|n| (7, Some(n), number))
}

/// What a line holds behind its bullet or number.
fn item(line: &str) -> Option<&str> {
    let text = line.trim();
    text.strip_prefix(['-', '*', '•', '+']).filter(|rest| rest.starts_with(char::is_whitespace) || text.starts_with(['-', '•']) && rest.starts_with(char::is_alphabetic)).or_else(|| text.split_once(['.', ')']).filter(|(n, rest)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) && rest.starts_with(char::is_whitespace)).map(|(_, rest)| rest)).map(str::trim)
}

/// One line more for a list: an item, or the rest of the one before it.
fn add(list: &mut Vec<String>, line: &str, fresh: bool) {
    let text = line.trim();
    match (item(line), list.last_mut()) {
        (Some(item), _) => list.push(item.to_string()),
        (None, Some(last)) if !fresh && !text.is_empty() => last.push_str(&format!(" {text}")),
        (None, _) if !text.is_empty() => list.push(text.to_string()),
        _ => {}
    }
}

/// The sentences of a text without bullets.
fn sentences(text: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        out.last_mut().unwrap().push(c);
        if matches!(c, '。' | '！' | '？') || matches!(c, '.' | '!' | '?') && chars.peek().is_some_and(|next| next.is_whitespace()) {
            out.push(String::new());
        }
    }
    out.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

pub fn read(summary: &str) -> Told {
    let (mut rest, mut told) = (Vec::new(), Told::default());
    // The section the lines stand in, and how deep its heading is.
    let (mut inside, mut depth, mut fresh) = (None, 0, true);
    // A heading within a section divides it and does not end it. It goes
    // before its lines, and is a line itself when it has none.
    let mut topic: Option<(String, usize)> = None;
    for line in summary.lines().chain(["# 1"]) {
        if let Some((deep, named, number)) = heading(line) {
            let section = named.or(number);
            fresh = true;
            if let Some(list) = told.list(inside) {
                if let Some((topic, from)) = topic.take() {
                    if list.len() == from {
                        list.push(topic);
                    } else {
                        list[from..].iter_mut().for_each(|line| *line = format!("{topic}: {line}"));
                    }
                }
                // `### 1. Ports` and `### State of the pier` divide it too.
                if deep > depth && !keeps(named) {
                    topic = Some((line.trim().trim_matches(['#', '*', ':', ' ']).to_string(), list.len()));
                    continue;
                }
            }
            if section.is_none() && inside.is_some() && deep > depth {
                rest.push(line);
                continue;
            }
            (inside, depth) = (section, deep);
            if !keeps(inside) {
                rest.push(line);
            }
            continue;
        }
        match inside {
            Some(3 | 4) => add(&mut told.learned, line, fresh),
            Some(7) => add(&mut told.failed, line, fresh),
            _ => {
                rest.push(line);
                if inside.is_none() {
                    match item(line) {
                        Some(item) => told.loose.push(item.to_string()),
                        None => told.loose.extend(sentences(line)),
                    }
                }
            }
        }
        fresh = line.trim().is_empty();
    }
    // Without the one that closed the last section.
    rest.pop();
    told.rest = rest.join("\n").trim().to_string();
    if told.rest.is_empty() {
        told.rest = summary.trim().to_string();
    }
    told
}

/// Whether `summary` still says `line`: most of its words, and every number.
pub fn says(summary: &str, line: &str) -> bool {
    let all: HashSet<String> = words_of(summary).into_iter().collect();
    let words: HashSet<String> = words_of(line).into_iter().collect();
    let numbers = |w: &&String| w.contains(|c: char| c.is_ascii_digit());
    words.intersection(&all).count() * 5 >= words.len() * 4 && words.iter().filter(numbers).all(|w| all.contains(w))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOUND: &str = "The gauge answers on port 47113";
    const CHOSEN: &str = "The constants of 2024 are used, as those of 2025 lack Husum";
    const BROKE: &str = "tried the chart picture; failed because its scale is cut off";

    #[test]
    fn what_a_summary_found_is_kept_however_it_is_shaped() {
        for (shape, summary) in [
            ("as asked for", format!("## 1 Goal\nThe calendar.\n\n## 3 Key findings and evidence\n- {FOUND}\n\n## 4 Decisions\n- {CHOSEN}\n\n## 7 Tried and failed\n- {BROKE}\n\n## 9 Next steps\n- Go on.")),
            ("other words, marks and order", format!("**Next:**\n- Go on.\n\n**What I learned so far:**\n* {FOUND}\n\n**Design decisions:**\n1. {CHOSEN}\n\n**Dead ends**\n{BROKE}\n\n**Objective**\nThe calendar.")),
            ("another language", format!("# 1. Ziel\nThe calendar.\n# 3. Erkenntnisse\n- {FOUND}\n# 4. Entscheidungen\n- {CHOSEN}\n# 7. Ohne Erfolg versucht\n- {BROKE}\n# 9. Weiter\n- Go on.")),
            ("no marks", format!("Goal:\nThe calendar.\n\nKey findings:\n- {FOUND}\n\nDecisions:\n- {CHOSEN}\n\nTried and failed:\n- {BROKE}\n\nNext steps:\n- Go on.")),
            ("divided within", format!("## Goal\nThe calendar.\n\n## Findings\n**{FOUND}**\n### Decisions\n- {CHOSEN}\n## Tried and failed\n- {BROKE}\n## Next steps\n- Go on.")),
        ] {
            let told = read(&summary);
            assert_eq!((told.learned, told.failed), (vec![FOUND.to_string(), CHOSEN.to_string()], vec![BROKE.to_string()]), "{shape}");
            assert!(told.rest.contains("The calendar.") && told.rest.contains("Go on.") && !told.rest.contains("47113"), "{shape}: {}", told.rest);
            assert_eq!(told.loose, Vec::<String>::new(), "{shape}");
        }
    }

    #[test]
    fn what_stands_under_no_such_heading_is_remembered_apart() {
        let told = read(&format!("The calendar is half done. {FOUND}. {CHOSEN}.\n- Go on with May"));
        assert_eq!(told.loose, ["The calendar is half done.", &format!("{FOUND}."), &format!("{CHOSEN}."), "Go on with May"]);
        assert!(told.rest.contains(FOUND) && told.learned.is_empty());
        let told = read(&format!("## Ziel\nDer Kalender.\n## Was ich weiß\n- {FOUND}\n## Decisions\n- {CHOSEN}"));
        assert_eq!((told.learned.len(), told.loose.contains(&FOUND.to_string())), (1, true));
        let told = read("## Findings\n- It rains\n### 1. Ports\n- 47113 is the gauge\n- 47200 is free\n## Next steps\n- Go on");
        assert_eq!((told.learned, told.rest.as_str()), (vec!["It rains".to_string(), "1. Ports: 47113 is the gauge".into(), "1. Ports: 47200 is free".into()], "## Next steps\n- Go on"));
        // What is open is no decision, and a profile is no file.
        assert_eq!(read("## Open decisions\n- Which colour?").learned, Vec::<String>::new());
        assert_eq!(heading("## 3D models"), Some((2, None, None)));
        assert_eq!(heading("## Profile"), Some((2, None, None)));
        assert!(says("On port 47113 the gauge answers again.", FOUND) && !says("The gauge answers on port 47200.", FOUND));
    }
}
