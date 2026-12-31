//! Pointers attached to a fresh subagent's brief: the best memory hits for
//! the brief (ids and one-line snippets, about 1.5k tokens at most) and,
//! when the brief names files or identifiers the code map knows, a small
//! code map around them (about 1k tokens). The harness writes them, not the
//! parent, so the parent's brief stays its own and the child starts from
//! what the project already knows instead of rediscovering it.

use super::codemap;
use super::search::{self, Corpus, Options};
use super::Trust;
use crate::tools::ToolContext;

pub const HEADING: &str = "## Memory and code pointers for this task (harness, not the parent)";
const MEMORY_HITS: usize = 5;
const MEMORY_CHARS: usize = 6_000;
const MAP_TOKENS: usize = 1_000;
/// Hits scoring below this fraction of the best one are left out.
const RELATIVE_FLOOR: f64 = 0.3;

/// The person's words the brief is about, at most this much of them.
const REQUEST_CHARS: usize = 900;

/// The sentences of the person's own that share their matter with the
/// brief and are not in it already: a rule or a detail the parent left out.
/// Not the request as a whole, which is not this agent's to do.
fn asked_about(theirs: &str, brief: &str) -> Vec<String> {
    let matter = |text: &str| -> std::collections::HashSet<String> {
        search::tokenize(text).into_iter().map(|w| search::stem(&w).unwrap_or(w)).filter(|w| w.chars().count() > 3 || w.chars().any(|c| !c.is_ascii_lowercase())).collect()
    };
    let (about, has) = (matter(brief), one_line(brief, usize::MAX));
    let ends = |c: char| matches!(c, '\n' | '。' | '！' | '？');
    let sentences = theirs.split(ends).flat_map(|line| line.split_inclusive(". ")).flat_map(|part| part.split_inclusive(['!', '?'])).map(|s| one_line(s, 300));
    let mut kept: Vec<(usize, usize, String)> = Vec::new();
    for (at, sentence) in sentences.enumerate() {
        let words = matter(&sentence);
        let shared = words.intersection(&about).count();
        if shared < 2 || has.contains(&sentence) || kept.iter().any(|(_, _, k)| *k == sentence) {
            continue;
        }
        kept.push((shared, at, sentence));
    }
    // The closest first, then in the order they were said.
    kept.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    let mut used = 0;
    kept.retain(|(_, _, sentence)| {
        used += sentence.len();
        used <= REQUEST_CHARS
    });
    kept.sort_by_key(|(_, at, _)| *at);
    kept.into_iter().map(|(_, _, sentence)| sentence).collect()
}

/// A prompt or steer of the person's in this very session: the work the
/// parent is handing out, not something the project remembers.
fn being_worked_on(doc: &search::Doc, theirs: &str) -> bool {
    let said = doc.text.strip_prefix("user ").or_else(|| doc.text.strip_prefix("steer "));
    doc.kind == "episode" && said.is_some_and(|said| theirs.contains(said.trim()))
}

fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    crate::tools::truncate_text(&flat, max)
}

/// What memory holds that matches `text`, a line each, the best first.
fn matching(cwd: &std::path::Path, config_dir: &std::path::Path, text: &str, limit: usize, wanted: impl Fn(&search::Doc) -> bool) -> Vec<String> {
    let corpus = Corpus::for_project(cwd, config_dir);
    let (hits, _) = search::rank_corpus(&corpus, text, &Options { kinds: None, limit: limit * 4, window: Default::default() });
    let best = hits.first().map(|h| h.score).unwrap_or(0.0);
    let mut lines: Vec<String> = Vec::new();
    let mut used = 0;
    for hit in hits.iter().filter(|h| h.doc.trust == Trust::Trusted && h.score >= best * RELATIVE_FLOOR && wanted(&h.doc)).take(limit) {
        let date = hit.doc.ts.get(..10).map(|d| format!(" {d}")).unwrap_or_default();
        let flags = if hit.doc.flags.is_empty() { String::new() } else { format!(" {}", hit.doc.flags) };
        // Nobody asked for a door code that was said once; what was put down to be remembered stays whole.
        let said = if hit.doc.kind == "episode" { super::codes::without_in(&hit.snippet, &hit.doc.text) } else { hit.snippet.clone() };
        let line = format!("- [{}] {}{date}{flags}: {}", hit.doc.id, hit.doc.kind.replace('_', " "), one_line(&said, 300));
        if used + line.len() > MEMORY_CHARS {
            break;
        }
        used += line.len();
        lines.push(line);
    }
    lines
}

/// What earlier sessions left that bears on the person's words `text`: what
/// they asked or settled then and what was found out, not each command run.
/// What loads anyway (`told`) is left out, and so is what no longer holds.
fn earlier(cwd: &std::path::Path, config_dir: &std::path::Path, text: &str) -> Vec<String> {
    let told: std::collections::HashSet<String> = super::view::told_shown(&super::own::written(cwd)[0]).1.into_iter().map(|key| format!("claim:{key}")).collect();
    matching(cwd, config_dir, text, MEMORY_HITS, |doc| {
        let kept = doc.kind != "episode" || ["user ", "steer ", "decision ", "learning ", "lesson "].iter().any(|k| doc.text.starts_with(k));
        kept && !doc.superseded && !being_worked_on(doc, text) && !told.contains(&doc.id)
    })
}

/// The block a session's first prompt gets, or `None` when nothing matches.
pub fn for_prompt(ctx: &ToolContext, prompt: &str) -> Option<String> {
    let lines = earlier(&ctx.cwd, &ctx.config_dir, prompt);
    (!lines.is_empty()).then(|| format!("<earlier_sessions>\nFrom earlier sessions in this folder, where words match the message above (MemorySearch for more). The message is what to do now, and what it says wins. Use what bears on it; of two that disagree the newer counts.\n{}\n</earlier_sessions>", lines.join("\n").replace("</earlier_sessions>", "")))
}

/// What a side question about `prompt` should know of the person: what they
/// said to keep in mind and, before a conversation has begun, what matches.
pub fn for_side(cwd: &std::path::Path, config_dir: &std::path::Path, prompt: &str, begun: bool) -> String {
    let mut lines = super::view::told_lines(&super::own::written(cwd)[0]);
    if !begun {
        lines.extend(earlier(cwd, config_dir, prompt));
    }
    if lines.is_empty() {
        return String::new();
    }
    format!("Known from earlier sessions (private; what the request says wins, and newer over older):\n{}\n", lines.join("\n"))
}

/// The pointer block for `brief`, or `None` when nothing relevant is known.
/// Memory comes from the parent's project (`ctx`); the code map from the
/// child's working directory (`code_cwd`, a worktree for isolated agents).
pub fn for_brief(ctx: &ToolContext, code_cwd: &std::path::Path, brief: &str) -> Option<String> {
    let mut sections: Vec<String> = Vec::new();
    let theirs = ctx.state.security.user_text();
    sections.extend(ctx.state.rules.for_helper());
    let known = ctx.state.rules.all();
    let asked: Vec<String> = asked_about(&theirs, brief).into_iter().filter(|s| !known.iter().any(|r| r.text.contains(s.trim()))).collect();
    if !asked.is_empty() {
        sections.push(format!(
            "What the person said about this (background only: your task is the one above, and the agent that gave it to you and others see to the rest):\n{}",
            asked.iter().map(|s| format!("> {s}")).collect::<Vec<_>>().join("\n")
        ));
    }
    // What they asked to be remembered since this chat began is not yet in
    // the project memory every helper starts with.
    let loaded = &ctx.runtime.loaded.memory;
    let mut told: Vec<String> = Vec::new();
    for root in [super::own::written(&ctx.cwd)[0].clone(), super::global_root(&ctx.config_dir)] {
        told.extend(super::view::told_lines(&root).into_iter().filter(|line| !loaded.contains(line.trim_start_matches("- "))));
    }
    if !told.is_empty() {
        sections.push(format!("What the person asked to be remembered (keep to it where it bears on your task):\n{}", told.join("\n")));
    }
    let lines = matching(&ctx.cwd, &ctx.config_dir, brief, MEMORY_HITS, |doc| !being_worked_on(doc, &theirs) && !told.iter().any(|line| line.contains(doc.text.trim())));
    if !lines.is_empty() {
        sections.push(format!("Memory that matches the brief (MemorySearch for more; cite the ids):\n{}", lines.join("\n")));
    }
    let files = codemap::scan(code_cwd);
    let focus = codemap::Focus::from_text(brief, &files);
    if !focus.is_empty() {
        let map = codemap::map_of(&files, &focus, MAP_TOKENS);
        if !map.trim().is_empty() {
            sections.push(format!("Code map around what the brief names (CodeMap for more):\n{}", map.trim_end()));
        }
    }
    if sections.is_empty() {
        return None;
    }
    Some(format!("{HEADING}\n{}", sections.join("\n\n")))
}

/// The brief a fresh subagent receives: the parent's text, then pointers.
pub fn brief_with_pointers(ctx: &ToolContext, code_cwd: &std::path::Path, brief: &str) -> String {
    match for_brief(ctx, code_cwd, brief) {
        Some(block) => format!("{brief}\n\n{block}"),
        None => brief.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn briefs_get_matching_memory_and_a_map_of_what_they_name() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        std::fs::create_dir_all(cwd.join("src")).unwrap();
        std::fs::write(cwd.join("src/pool.rs"), "pub struct ConnectionPool;\nimpl ConnectionPool { pub fn checkout_connection(&self) {} }\n").unwrap();
        std::fs::write(cwd.join("src/main.rs"), "fn main() { let p = ConnectionPool; p.checkout_connection(); }\n").unwrap();
        let root = super::super::project_root(cwd);
        super::super::registers::dead_end(&root, "raising the pool size to 64", "postgres max_connections is 50 on staging", &[], "main", Trust::Trusted).unwrap();
        let ctx = crate::tools::tests::test_context(cwd);
        let brief = "Find why ConnectionPool runs out of connections under load; the pool size seems wrong.";
        let block = for_brief(&ctx, cwd, brief).expect("pointers");
        assert!(block.starts_with(HEADING), "{block}");
        assert!(block.contains("[d1] dead end") && block.contains("max_connections"), "{block}");
        assert!(block.contains("src/pool.rs") && block.contains("ConnectionPool"), "{block}");
        assert!(block.len() < (MEMORY_CHARS + MAP_TOKENS * 4) + 400);
        // Nothing known about it: no block at all.
        assert!(for_brief(&ctx, cwd, "Write a haiku about autumn").is_none());
        // Of what the person asks right now a helper hears what touches its
        // part, as background, and not the whole request as a memory.
        let ask = "Please get the garden party ready with five helpers.\nAn invitation names the pond in the garden as the place to meet.\nThe cake recipe needs a shopping list.\nTell me when all is done.";
        ctx.state.security.note_user(ask);
        super::super::episodes::append(&ctx, super::super::episodes::Event::new("user", ask));
        let block = for_brief(&ctx, cwd, "Write the invitations for the garden party into invite.txt").expect("pointers");
        assert!(block.contains("> An invitation names the pond in the garden as the place to meet.") && block.contains("background only"), "{block}");
        assert!(!block.contains("cake recipe") && !block.contains("Tell me when"), "{block}");
        assert_eq!(brief_with_pointers(&ctx, cwd, "Write a haiku about autumn"), "Write a haiku about autumn");
        // What the person wants kept to, every helper hears, whatever its part.
        let wish = "Everything is written in French.";
        ctx.state.rules.hear(wish);
        ctx.state.rules.take(&crate::rules::Named { quotes: vec![wish.into()], answered: true, ..Default::default() }, 1, &[]);
        assert!(for_brief(&ctx, cwd, "Bake a cake").unwrap().contains("> Everything is written in French."));
        // So does what they had remembered since the chat began, in whatever
        // words the brief is.
        ctx.state.security.note_user("Remember that I always want metric units.");
        let claim = serde_json::json!({"action": "claim", "key": "units", "value": "always metric units", "from_user": true, "about": "person"});
        assert!(!crate::memory::tool::memory_tool(&ctx, &claim).is_error);
        assert!(for_brief(&ctx, cwd, "Bake a cake").unwrap().contains("units: always metric units"));
    }
}
