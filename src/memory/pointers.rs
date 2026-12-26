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

fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    crate::tools::truncate_text(&flat, max)
}

/// The pointer block for `brief`, or `None` when nothing relevant is known.
/// Memory comes from the parent's project (`ctx`); the code map from the
/// child's working directory (`code_cwd`, a worktree for isolated agents).
pub fn for_brief(ctx: &ToolContext, code_cwd: &std::path::Path, brief: &str) -> Option<String> {
    let mut sections: Vec<String> = Vec::new();
    let corpus = Corpus::for_project(&ctx.cwd, &ctx.config_dir);
    let (hits, _) = search::rank_corpus(&corpus, brief, &Options { kinds: None, limit: MEMORY_HITS, window: Default::default() });
    let best = hits.first().map(|h| h.score).unwrap_or(0.0);
    let mut lines: Vec<String> = Vec::new();
    let mut used = 0;
    for hit in hits.iter().filter(|h| h.doc.trust == Trust::Trusted && h.score >= best * RELATIVE_FLOOR) {
        let date = hit.doc.ts.get(..10).map(|d| format!(" {d}")).unwrap_or_default();
        let flags = if hit.doc.flags.is_empty() { String::new() } else { format!(" {}", hit.doc.flags) };
        let line = format!("- [{}] {}{date}{flags}: {}", hit.doc.id, hit.doc.kind.replace('_', " "), one_line(&hit.snippet, 300));
        if used + line.len() > MEMORY_CHARS {
            break;
        }
        used += line.len();
        lines.push(line);
    }
    if !lines.is_empty() {
        sections.push(format!("Memory that matches the brief (MemorySearch for more; cite the ids):\n{}", lines.join("\n")));
    }
    // A round has it in its own brief.
    if !brief.contains(crate::practice::OPEN) {
        sections.extend(crate::practice::brief(&ctx.state));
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
        assert_eq!(brief_with_pointers(&ctx, cwd, "Write a haiku about autumn"), "Write a haiku about autumn");
    }
}
