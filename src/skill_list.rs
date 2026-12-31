//! The installed skills as the model sees them. Every name is in the list,
//! each opened by itself; how much each says about itself follows from the
//! room the model's window gives, shared evenly. A name left out is a skill
//! nobody opens; a list that says everything drowns the one that matters.

use crate::context::{LoadedContext, Skill};
use crate::tools::ToolContext;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

const HEADING: &str = "\n# Available skills\n";
/// Fewer characters than this about a skill say nothing.
const FEWEST: usize = 24;
/// Bytes a wide window gives at most. More words about each made models find
/// the right one less often (0.75 to 0.39 in a study with everything in full).
const MOST: usize = 16_000;

/// The section with everything the skills say; [`fit`] shortens it.
pub fn section(loaded: &LoadedContext, cwd: &Path) -> String {
    let all: Vec<&Skill> = loaded.skills.values().collect();
    // Those an agent made that nobody used for a while say only a few words,
    // and those that did not hold leave the list.
    let (dormant, gone) = crate::skill_record::resting(cwd, &all, loaded.settings.memory.limits().skill_dormant_sessions);
    let shown: Vec<&Skill> = all.into_iter().filter(|s| s.listed && !gone.contains(&s.name)).collect();
    if shown.is_empty() {
        return String::new();
    }
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let row = |indent: &str, s: &Skill| {
        let about = words(&s.description);
        if dormant.contains(&s.name) {
            return line(&format!("{indent}- {}", s.name), &about, FEW_WORDS);
        }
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
        // Not even that: a pack still says what it is for, and what it
        // holds. Those in no pack are the person's own and few: a name alone
        // does not say what they made it for.
        None => {
            let outer = rows.iter().filter(|(head, _)| !inside(head)).map(|(_, w)| w.chars().count());
            let each = share(outer, room.saturating_sub(named)).unwrap_or(0);
            let single = |head: &str| !inside(head) && !head.ends_with(" skills)");
            let own = rows.iter().filter(|(head, _)| single(head)).count();
            let least = if own * FEW_WORDS * 2 <= room { FEW_WORDS } else { 0 };
            for (i, (head, words)) in rows.iter().enumerate() {
                if !inside(head) {
                    list.push_str(&line(head, words, if single(head) { each.max(least) } else { each }));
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

/// What is ready for a request, for the question which of it it needs.
pub struct Ready {
    /// All of it in a few words each, the same for every request.
    pub all: String,
    /// In full, what has words of this request and is cut short there.
    pub near: String,
    /// More than what comes with Meccha.
    pub added: bool,
}

/// So many characters say what one is for, and so many all of it.
const FEW_WORDS: usize = 90;
const ALL_WORDS: usize = 500;
/// How many are shown in full.
const NEAR: usize = 8;

/// Brains of earlier work that are named, the newest.
const BRAINS: usize = 5;

/// The skills, the tool servers, the tools that wait and what earlier work
/// here found out.
pub fn ready(ctx: &ToolContext, request: &str, window: usize) -> Ready {
    let rt = &ctx.runtime;
    let now = rt.now();
    let mut rows: String = section(&now, &ctx.cwd).split_inclusive('\n').filter(|l| is_row(l)).collect();
    let mut added = now.skills.values().any(|s| !s.builtin);
    for server in rt.mcp.statuses().iter().filter(|s| s.error.is_none() && s.tools > 0) {
        let own = format!("[MCP server: {}] ", server.name);
        let tools: Vec<String> = rt.mcp.tools_of(&server.name).iter().zip(rt.mcp.defs_of(&server.name)).map(|(name, def)| {
            format!("{name} ({})", def.description.trim_start_matches(&own).split(". ").next().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" "))
        }).collect();
        rows.push_str(&format!("- {} (tool server): {}\n", server.name, tools.join(", ")));
        added = true;
    }
    for (name, about) in crate::tools::registry::waiting(ctx) {
        rows.push_str(&format!("- {name} (tool): {about}\n"));
    }
    // What earlier work here knows, for a request that goes on from it.
    if ctx.depth == 0 && ctx.state.brain.path().is_none() {
        for brain in crate::brain::tool::of_here(ctx).iter().take(BRAINS) {
            let about = &brain.about;
            rows.push_str(&format!("- {} (what earlier work here found out; for a request that goes on from it): {}\n", about.name.replace(": ", " "), about.goal.split_whitespace().collect::<Vec<_>>().join(" ")));
            added = true;
        }
        for brain in crate::brain::tool::of_elsewhere(ctx).iter().filter(|b| crate::brain::tool::near(b, request)).take(BRAINS) {
            // Its goal, which may be a request about somebody, only judged that.
            let brain = crate::brain::for_others(brain);
            rows.push_str(&format!("- {} (what earlier work in another folder learned; for a request close to it): {}\n", brain.about.name.replace(": ", " "), crate::brain::look::gist(&brain)));
            added = true;
        }
    }
    let rows: Vec<(&str, &str)> = rows.lines().map(|l| l.split_once(": ").unwrap_or((l, ""))).collect();
    let few: Vec<String> = rows.iter().map(|(head, words)| line(head, words, FEW_WORDS)).collect();
    let near = nearest(&rows, request).into_iter().filter(|i| few[*i].ends_with("…\n")).map(|i| line(rows[i].0.trim_start(), rows[i].1, ALL_WORDS)).collect();
    Ready { all: in_half_the_room(&few.concat(), window), near, added }
}

/// The rows that have words of `request` which few others have, the closest
/// first.
fn nearest(rows: &[(&str, &str)], request: &str) -> Vec<usize> {
    let words = |text: &str| -> BTreeSet<String> { text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 3).map(str::to_string).collect() };
    let texts: Vec<BTreeSet<String>> = rows.iter().map(|(head, about)| words(&format!("{head} {about}"))).collect();
    let mut scores: Vec<(f64, usize)> = (0..rows.len()).map(|i| (0.0, i)).collect();
    for asked in words(&request.chars().take(3_000).collect::<String>()) {
        // "paint" and "painting" are one word here.
        let has = |text: &BTreeSet<String>| text.iter().any(|w| w.starts_with(asked.as_str()) || asked.starts_with(w.as_str()));
        let hits: Vec<usize> = texts.iter().enumerate().filter(|(_, t)| has(t)).map(|(i, _)| i).collect();
        if hits.len() <= (rows.len() / 5).max(3) {
            hits.iter().for_each(|i| scores[*i].0 += 1.0 / hits.len() as f64);
        }
    }
    scores.retain(|(score, _)| *score > 0.0);
    scores.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    scores.into_iter().take(NEAR).map(|(_, i)| i).collect()
}

/// The name of a tool server or of a tool that waits, if `said` is one.
pub fn tool_named(ctx: &ToolContext, said: &str) -> Option<String> {
    let said = said.strip_prefix("mcp__").and_then(|rest| rest.split("__").next()).unwrap_or(said);
    let servers = ctx.runtime.mcp.statuses().into_iter().filter(|s| s.error.is_none()).map(|s| s.name);
    servers.chain(crate::tools::registry::waiting(ctx).into_iter().map(|(name, _)| name)).find(|name| name.eq_ignore_ascii_case(said)).or_else(|| brain_named(ctx, said).map(|b| b.about.name.clone()))
}

/// The brain of earlier work that `said` names, one from here first, while
/// none is open.
pub fn brain_named(ctx: &ToolContext, said: &str) -> Option<std::sync::Arc<crate::brain::Brain>> {
    let plain = |text: &str| text.replace(": ", " ").trim_matches(['“', '”', '"', ' ']).to_lowercase();
    if ctx.depth > 0 || ctx.state.brain.path().is_some() {
        return None;
    }
    crate::brain::tool::of_here(ctx).into_iter().chain(crate::brain::tool::of_elsewhere(ctx).iter().map(crate::brain::for_others)).find(|b| plain(&b.about.name) == plain(said))
}

/// Rows of what came later, in as much room as the list itself has half of.
pub fn in_half_the_room(rows: &str, window: usize) -> String {
    shortened(rows, (window * 4 / 50).min(MOST) / 2).unwrap_or_else(|| rows.to_string())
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

    /// Many packs leave no room for words: one's own skill has some still.
    #[test]
    fn ones_own_skill_says_what_it_is_for_among_many() {
        let packs: Vec<(String, usize)> = (0..40).flat_map(|n| [(format!("- pack-{n} (2 skills)"), 30), (format!("  - first-{n}"), 30), (format!("  - second-{n}"), 30)]).chain([("- mine".to_string(), 30)]).collect();
        let full = prompt(&packs.iter().map(|(head, n)| (head.as_str(), *n)).collect::<Vec<_>>());
        let short = fit(&full, 20_000);
        assert!(short.contains("\n- mine: word word") && short.contains("  first-7, second-7\n"), "{short}");
    }

    #[test]
    fn what_is_near_a_request_comes_first() {
        let rows = [("- oven", "Bakes bread and paints crusts"), ("- brush (tool)", "Painting a wall by hand"), ("- lamp", "Bends paper frames for lamps"), ("- wire", "Solders"), ("- glue", "Joins wood"), ("- saw", "Cuts wood")];
        assert_eq!(nearest(&rows, "Paint a paper lamp for my hall, please"), [2, 0, 1]);
        assert!(nearest(&rows, "What time is it?").is_empty());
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
