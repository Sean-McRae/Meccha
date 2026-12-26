//! The installed skills as the model sees them. Every name is in the list,
//! each opened by itself; how much each says about itself follows from the
//! room the model's window gives, shared evenly. A name left out is a skill
//! nobody opens; a list that says everything drowns the one that matters.

use crate::context::{LoadedContext, Skill};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

const HEADING: &str = "\n# Available skills\n";
/// Fewer characters than this about a skill say nothing.
const FEWEST: usize = 24;
/// Bytes a wide window gives at most. More words about each made models find
/// the right one less often (0.75 to 0.39 in a study with everything in full).
const MOST: usize = 16_000;

/// The section with everything the skills say; [`fit`] shortens it.
pub fn section(loaded: &LoadedContext, cwd: &Path) -> String {
    let listed: Vec<(String, PathBuf)> = loaded.skills.values().map(|s| (s.name.clone(), s.path.clone())).collect();
    // Learned skills nobody used for a while keep only their names.
    let dormant = crate::memory::skills::dormant_learned(cwd, &listed, loaded.settings.memory.limits().skill_dormant_sessions);
    let shown: Vec<&Skill> = loaded.skills.values().filter(|s| s.listed).collect();
    if shown.is_empty() {
        return String::new();
    }
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let row = |indent: &str, s: &Skill| {
        let about = if dormant.contains(&s.name) { String::new() } else { words(&s.description) };
        format!("{indent}- {}{}{}{about}\n", s.name, if s.builtin { " (built in)" } else { "" }, if about.is_empty() { "" } else { ": " })
    };
    // What opening one takes, measured: a guess is several times too high.
    let tokens = shown.iter().map(|s| s.body.len()).sum::<usize>() / 4 / shown.len();
    let mut out = format!(
        "{HEADING}Skills load detailed workflows on demand. When a part of the work matches one, open it by its name with the Skill tool; that takes about {} tokens. Paths in a skill resolve from its base directory.\n",
        crate::tools::thousands(tokens.div_ceil(100).max(1) * 100)
    );
    let mut packed: HashSet<&str> = HashSet::new();
    for plugin in &loaded.plugins {
        let own: Vec<&&Skill> = shown.iter().filter(|s| plugin.skills.contains(&s.name) && s.plugin.as_ref().is_some_and(|p| p.name == plugin.name)).collect();
        if own.len() > 1 {
            let (count, about) = (format!("{} skills", own.len()), words(&plugin.description));
            out.push_str(&format!("- {} ({count}){}\n", plugin.name, if about.is_empty() || about == count { String::new() } else { format!(": {about}") }));
            for skill in own {
                out.push_str(&row("  ", skill));
                packed.insert(&skill.name);
            }
        }
    }
    for skill in shown.iter().filter(|s| !packed.contains(s.name.as_str())) {
        out.push_str(&row("", skill));
    }
    if !loaded.gone.is_empty() {
        out.push_str(&format!("Installed, but their folders are gone, so nothing of them opens: {}.\n", loaded.gone.join(", ")));
    }
    out
}

/// The prompt with its list of skills in the room a window gives: a fiftieth
/// of it, up to [`MOST`]. Where that is short, all say less, the long ones first; names stay.
pub fn fit(prompt: &str, window: usize) -> String {
    let Some(at) = prompt.find(HEADING).map(|i| i + HEADING.len()) else { return prompt.to_string() };
    let from = at + prompt[at..].find('\n').map_or(prompt.len() - at, |i| i + 1);
    let end = from + prompt[from..].split_inclusive('\n').take_while(|l| is_row(l)).map(str::len).sum::<usize>();
    match shortened(&prompt[from..end], (window * 4 / 50).min(MOST)) {
        Some(list) => format!("{}{list}{}", &prompt[..from], &prompt[end..]),
        None => prompt.to_string(),
    }
}

fn is_row(line: &str) -> bool {
    line.starts_with("- ") || line.starts_with("  - ")
}

/// The rows in `room` bytes, where they take more.
fn shortened(rows: &str, room: usize) -> Option<String> {
    if rows.len() <= room {
        return None;
    }
    let rows: Vec<(&str, &str)> = rows.lines().map(|l| l.split_once(": ").unwrap_or((l, ""))).collect();
    let inside = |head: &str| head.starts_with(' ');
    let mut list = String::new();
    let named: usize = rows.iter().map(|(head, _)| head.len() + 6).sum();
    match share(rows.iter().map(|(_, w)| w.chars().count()), room.saturating_sub(named)) {
        Some(each) => rows.iter().for_each(|(head, words)| list.push_str(&line(head, words, each))),
        // Not even that: a pack still says what it is for, and what it holds.
        None => {
            let outer = rows.iter().filter(|(head, _)| !inside(head)).map(|(_, w)| w.chars().count());
            let each = share(outer, room.saturating_sub(named)).unwrap_or(0);
            for (i, (head, words)) in rows.iter().enumerate() {
                if !inside(head) {
                    list.push_str(&line(head, words, each));
                } else {
                    let first = !inside(rows[i - 1].0);
                    let last = rows.get(i + 1).is_none_or(|(next, _)| !inside(next));
                    list.push_str(&format!("{}{}{}", if first { "  " } else { ", " }, &head[4..], if last { "\n" } else { "" }));
                }
            }
        }
    }
    Some(list)
}

/// The names of the skills somebody installed, with a few words each, in half
/// the room: for the question which of them a request needs. None where there
/// is none.
pub fn installed(loaded: &LoadedContext, cwd: &Path, window: usize) -> Option<String> {
    let all = section(loaded, cwd);
    let rows: String = all.split_inclusive('\n').filter(|l| is_row(l) && !l.contains(" (built in)")).collect();
    (!rows.is_empty()).then(|| half(rows, window))
}

/// Rows in half the room a window gives.
pub fn half(rows: String, window: usize) -> String {
    shortened(&rows, (window * 4 / 50).min(MOST) / 2).unwrap_or(rows)
}

fn line(head: &str, words: &str, each: usize) -> String {
    let mut n = 0;
    let short = words.split(' ').take_while(|w| { n += w.chars().count() + 1; n <= each + 1 }).collect::<Vec<_>>().join(" ");
    match short.is_empty() {
        true => format!("{head}\n"),
        false => format!("{head}: {short}{}\n", if short.len() < words.len() { "…" } else { "" }),
    }
}

/// How long each may be so that all fit: what the short ones leave goes to
/// the long ones. None where that is too little to say anything.
fn share(lengths: impl Iterator<Item = usize>, room: usize) -> Option<usize> {
    let mut all: Vec<usize> = lengths.filter(|n| *n > 0).collect();
    all.sort_unstable();
    let mut left = room;
    for (i, length) in all.iter().enumerate() {
        let each = left / (all.len() - i);
        if *length > each {
            return (each >= FEWEST).then_some(each);
        }
        left -= length;
    }
    Some(usize::MAX - 1)
}

/// What was installed when a session last ran: skills by pack, those that
/// belong to none under "".
#[derive(Default, Serialize, Deserialize, PartialEq)]
struct Installed(BTreeMap<String, Vec<String>>);

/// What came and went since the session in `dir` last ran, in one line, and
/// a note of how it is now for the next time. Nothing the first time.
pub fn changed(dir: &Path, loaded: &LoadedContext) -> Option<String> {
    let path = dir.join("skills.json");
    let mut now = Installed::default();
    for skill in loaded.skills.values().filter(|s| !s.builtin) {
        now.0.entry(skill.plugin.as_ref().map(|p| p.name.clone()).unwrap_or_default()).or_default().push(skill.name.clone());
    }
    let before: Option<Installed> = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok());
    if before.as_ref() == Some(&now) {
        return None;
    }
    if std::fs::create_dir_all(dir).is_ok() {
        let _ = std::fs::write(&path, serde_json::to_vec(&now).unwrap_or_default());
    }
    let before = before?;
    let missing = |a: &Installed, b: &Installed| -> Vec<String> {
        a.0.iter().filter_map(|(pack, skills)| {
            let there = b.0.get(pack);
            if there.is_none() && !pack.is_empty() {
                return Some(format!("{pack} ({} skill{})", skills.len(), if skills.len() == 1 { "" } else { "s" }));
            }
            let names: Vec<&str> = skills.iter().filter(|s| !there.is_some_and(|t| t.contains(s))).map(String::as_str).collect();
            (!names.is_empty()).then(|| if pack.is_empty() { names.join(", ") } else { format!("{} in {pack}", names.join(", ")) })
        }).collect()
    };
    let (new, gone) = (missing(&now, &before), missing(&before, &now));
    let part = |title: &str, list: Vec<String>| if list.is_empty() { String::new() } else { format!(" {title}: {}.", list.join("; ")) };
    Some(format!("The installed skills changed since this session last ran.{}{}", part("New", new), part("Gone", gone)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(rows: &[(&str, usize)]) -> String {
        let rows: String = rows.iter().map(|(head, n)| format!("{head}: {}\n", "word ".repeat(*n).trim_end())).collect();
        format!("Before{HEADING}How to open one.\n{rows}\n# After\n- stays: {}\n", "x".repeat(400))
    }

    #[test]
    fn names_stay_and_words_share_the_room() {
        let full = prompt(&[("- pack (2 skills)", 20), ("  - long", 200), ("  - short", 4), ("- own", 200)]);
        assert_eq!(fit(&full, 200_000), full, "what fits is left alone");
        let some = fit(&full, 10_000);
        let long = |p: &str, name: &str| p.lines().find(|l| l.trim_start().starts_with(name)).unwrap().len();
        assert!(some.contains("  - short: word word word word\n") && some.contains("word…\n") && some.ends_with(&full[full.find("\n# After").unwrap()..]), "{some}");
        assert!(long(&some, "- long").abs_diff(long(&some, "- own")) < 8, "{some}");
        let none = fit(&full, 1_000);
        assert!(none.contains("\n- pack (2 skills)\n  long, short\n- own\n\n# After"), "{none}");
        assert_eq!(fit("no list", 10), "no list");
    }

    #[test]
    fn a_session_says_what_came_and_went_since_it_last_ran() {
        let dir = tempfile::tempdir().unwrap();
        let session = dir.path().join("session");
        let load = |packs: &[(&str, &[&str])]| {
            let roots = packs.iter().map(|(pack, skills)| {
                let root = dir.path().join(pack);
                let _ = std::fs::remove_dir_all(&root);
                for skill in *skills {
                    std::fs::create_dir_all(root.join("skills").join(skill)).unwrap();
                    std::fs::write(root.join("skills").join(skill).join("SKILL.md"), format!("---\nname: {skill}\ndescription: d\n---\nDo it.")).unwrap();
                }
                root
            }).collect();
            crate::context::load_context(&crate::context::LoadOptions { cwd: dir.path().into(), add_dirs: vec![], sources: Default::default(), settings_override: None, agents_json: None, plugin_dirs: roots, mcp_configs: vec![], bare: true, trust: Some(true) })
        };
        let first = load(&[("film", &["cut", "light"]), ("shape", &["mesh", "uv"])]);
        assert_eq!(changed(&session, &first), None, "nothing is known of before");
        assert_eq!(changed(&session, &first), None);
        let said = changed(&session, &load(&[("film", &["cut", "sound"]), ("paint", &["brush"])])).unwrap();
        assert_eq!(said, "The installed skills changed since this session last ran. New: sound in film; paint (1 skill). Gone: light in film; shape (2 skills).");
    }
}
