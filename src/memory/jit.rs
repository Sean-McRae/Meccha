//! Just-in-time instructions and pointers, appended to the tool result
//! that made them relevant (so the cached prompt prefix never changes):
//!
//! - rules with `paths:` frontmatter (`.meccha/rules/*.md`,
//!   `<config>/rules/*.md`) load the first time a tool touches a matching
//!   file; rules without `paths` load at startup as before;
//! - `MECCHA.md` / `AGENTS.md` in a subdirectory of the working directory
//!   load the first time a tool touches a file under it (ancestors load at
//!   startup);
//! - when a file a note lists in `sources:` is first read or edited, one
//!   line names the note (and its flags), so the model can decide to read
//!   it;
//! - error-keyed recall (`recall`).
//!
//! Each delivery happens once per agent session.

use super::{notes, Kind, Scope};
use crate::tools::{ToolContext, ToolOutcome};
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde_json::Value;
use std::path::{Path, PathBuf};

const MAX_INSTRUCTION_CHARS: usize = 20_000;

/// Whether rule text is scoped to paths (`paths:` in its frontmatter).
pub fn is_path_scoped(text: &str) -> bool {
    let (fields, _) = notes::parse_frontmatter(text);
    fields.iter().any(|(k, v)| k == "paths" && !notes::parse_list(v).is_empty())
}

pub fn is_path_scoped_file(path: &Path) -> bool {
    std::fs::read_to_string(path).map(|t| is_path_scoped(&t)).unwrap_or(false)
}

/// A rule that loads only for matching files.
pub struct ScopedRule {
    pub file: PathBuf,
    /// Globs are relative to this directory (the project the rules
    /// directory belongs to, or the working directory for global rules).
    pub base: PathBuf,
    pub globs: GlobSet,
    pub patterns: Vec<String>,
    pub body: String,
}

fn rule_files(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = walkdir::WalkDir::new(dir)
        .max_depth(5)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file() && e.path().extension().is_some_and(|x| x == "md"))
        .map(|e| e.path().to_path_buf())
        .collect();
    out.sort();
    out
}

fn scoped_rule(file: &Path, base: &Path) -> Option<ScopedRule> {
    let text = std::fs::read_to_string(file).ok()?;
    let (fields, body) = notes::parse_frontmatter(&text);
    let patterns = fields.iter().find(|(k, _)| k == "paths").map(|(_, v)| notes::parse_list(v)).unwrap_or_default();
    if patterns.is_empty() {
        return None;
    }
    let mut builder = GlobSetBuilder::new();
    for pattern in &patterns {
        let pattern = pattern.trim_start_matches("./");
        if let Ok(glob) = Glob::new(pattern) {
            builder.add(glob);
        }
        // `src/**` also matches files directly in `src/`; a bare name
        // matches at any depth.
        if !pattern.contains('/') {
            if let Ok(glob) = Glob::new(&format!("**/{pattern}")) {
                builder.add(glob);
            }
        }
    }
    Some(ScopedRule { file: file.to_path_buf(), base: base.to_path_buf(), globs: builder.build().ok()?, patterns, body: body.trim().to_string() })
}

/// Path-scoped rules visible from `cwd`: global ones and every ancestor's
/// `.meccha/rules`.
pub fn scoped_rules(cwd: &Path, config_dir: &Path) -> Vec<ScopedRule> {
    let mut out = Vec::new();
    for file in rule_files(&config_dir.join("rules")) {
        out.extend(scoped_rule(&file, cwd));
    }
    let mut dirs: Vec<&Path> = cwd.ancestors().collect();
    dirs.reverse();
    for dir in dirs {
        for file in rule_files(&dir.join(".meccha/rules")) {
            out.extend(scoped_rule(&file, dir));
        }
    }
    out
}

/// Files a tool call touches: file arguments, a Grep or Glob path, and
/// Bash arguments that name existing paths inside the working directory.
pub fn touched_paths(cwd: &Path, name: &str, input: &Value) -> Vec<PathBuf> {
    let str_arg = |key: &str| input.get(key).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());
    let resolve = |raw: &str| crate::config::normalize_path(&crate::config::resolve_user_path(raw, cwd));
    let mut out = Vec::new();
    match name {
        "Read" | "Write" | "Edit" | "MultiEdit" => out.extend(str_arg("file_path").map(resolve)),
        "NotebookEdit" => out.extend(str_arg("notebook_path").map(resolve)),
        "Grep" | "Glob" => out.extend(str_arg("path").map(resolve)),
        "Bash" => {
            let command = str_arg("command").unwrap_or("");
            for word in command.split(|c: char| c.is_whitespace() || matches!(c, ';' | '|' | '&' | '(' | ')' | '<' | '>' | '"' | '\'' | '`' | '=')).take(200) {
                if word.is_empty() || word.starts_with('-') || !(word.contains('/') || word.contains('.')) {
                    continue;
                }
                let path = resolve(word);
                if path.starts_with(cwd) && path != cwd && path.exists() && !out.contains(&path) {
                    out.push(path);
                }
                if out.len() >= 20 {
                    break;
                }
            }
        }
        _ => {}
    }
    out
}

fn rel(cwd: &Path, path: &Path) -> String {
    crate::tools::fs_tools::rel_display(cwd, path)
}

fn clip(text: &str) -> String {
    crate::tools::truncate_text(text.trim(), MAX_INSTRUCTION_CHARS)
}

/// Instructions newly relevant because `paths` were touched.
fn instructions(ctx: &ToolContext, paths: &[PathBuf]) -> Vec<String> {
    let mem = &ctx.state.memory;
    let cwd = crate::config::normalize_path(&ctx.cwd);
    let mut out = Vec::new();
    for path in paths {
        // Subdirectory MECCHA.md / AGENTS.md, outermost first.
        let mut dirs: Vec<&Path> = path.ancestors().skip(if path.is_dir() { 0 } else { 1 }).take_while(|d| d.starts_with(&cwd) && *d != cwd).collect();
        dirs.reverse();
        for dir in dirs {
            for name in ["MECCHA.md", "AGENTS.md"] {
                let file = dir.join(name);
                if !file.is_file() || !mem.deliver_once(&ctx.session_id, &format!("file:{}", file.display())) {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&file) else { continue };
                if text.trim().is_empty() {
                    continue;
                }
                let label = format!("Instructions for {}/ ({})", rel(&cwd, dir), rel(&cwd, &file));
                mem.remember_instructions(&ctx.session_id, &label, &text);
                out.push(format!("[Meccha: {label}, loaded because you touched {}]\n{}", rel(&cwd, path), clip(&text)));
            }
        }
    }
    let rules = scoped_rules(&cwd, &ctx.config_dir);
    for rule in rules {
        let hit = paths.iter().find(|p| p.strip_prefix(&rule.base).map(|r| rule.globs.is_match(r)).unwrap_or(false));
        let Some(hit) = hit else { continue };
        if !mem.deliver_once(&ctx.session_id, &format!("rule:{}", rule.file.display())) {
            continue;
        }
        let shown = if rule.file.starts_with(&cwd) { rel(&cwd, &rule.file) } else { meccha_sys::path::shown(&rule.file) };
        let label = format!("Rule {shown} (paths: {})", rule.patterns.join(", "));
        mem.remember_instructions(&ctx.session_id, &label, &rule.body);
        out.push(format!("[Meccha: {label}, loaded because you touched {}]\n{}", rel(&cwd, hit), clip(&rule.body)));
    }
    out
}

/// Notes that list `path` among their sources, with their flags.
pub fn notes_covering(ctx: &ToolContext, path: &Path) -> Vec<String> {
    let path = crate::config::normalize_path(path);
    let mut out = Vec::new();
    for (root, scope) in super::roots(&ctx.cwd).into_iter().chain([(super::global_root(&ctx.config_dir), Scope::Global)]) {
        if !root.is_dir() {
            continue;
        }
        let base = super::store_base(&root, scope);
        let mut states: Option<std::collections::BTreeMap<String, notes::NoteInfo>> = None;
        for entry in walkdir::WalkDir::new(&root).max_depth(4).into_iter().flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let Ok(rel) = entry.path().strip_prefix(&root).map(|p| p.to_string_lossy().replace('\\', "/")) else { continue };
            if !matches!(super::kind_of_rel(&rel), Kind::Note | Kind::Decision) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(entry.path()) else { continue };
            let (fields, _) = notes::parse_frontmatter(&text);
            let sources = fields.iter().find(|(k, _)| k == "sources").map(|(_, v)| notes::parse_list(v)).unwrap_or_default();
            let covers = sources.iter().any(|source| {
                let raw = source.strip_prefix("file:").unwrap_or(source);
                let raw = raw.rsplit_once('@').map(|(p, h)| if h.chars().all(|c| c.is_ascii_hexdigit()) { p } else { raw }).unwrap_or(raw);
                !raw.starts_with("http") && crate::config::normalize_path(&crate::config::resolve_user_path(raw, &base)) == path
            });
            if !covers {
                continue;
            }
            let flags = states.get_or_insert_with(|| notes::note_states(&root, scope)).get(&rel).map(|n| n.flags()).unwrap_or_default();
            let prefix = match scope {
                Scope::Global => "global:",
                Scope::Local => "local:",
                Scope::Project => "",
            };
            out.push(if flags.is_empty() { format!("{prefix}{rel}") } else { format!("{prefix}{rel} {flags}") });
        }
    }
    out
}

fn note_pointers(ctx: &ToolContext, name: &str, paths: &[PathBuf]) -> Vec<String> {
    if !matches!(name, "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit") {
        return Vec::new();
    }
    let mut out = Vec::new();
    for path in paths {
        if super::classify(path, &ctx.config_dir).is_some() {
            continue;
        }
        let covering = notes_covering(ctx, path);
        if covering.is_empty() || !ctx.state.memory.deliver_once(&ctx.session_id, &format!("note:{}", path.display())) {
            continue;
        }
        let verb = if covering.len() == 1 { "covers" } else { "cover" };
        out.push(format!("[Meccha: {} {verb} this file; Read it if it matters here]", covering.join(", ")));
    }
    out
}

/// The words of a call's arguments, the first few thousand characters.
fn words_of(input: &Value) -> String {
    fn gather(value: &Value, out: &mut String) {
        match value {
            Value::String(text) => {
                out.push(' ');
                out.extend(text.chars().take(4_000usize.saturating_sub(out.len())));
            }
            Value::Array(all) => all.iter().for_each(|one| gather(one, out)),
            Value::Object(all) => all.values().for_each(|one| gather(one, out)),
            _ => {}
        }
    }
    let mut out = String::new();
    gather(input, &mut out);
    out
}

/// Text to append to a finished tool call's result: instructions and
/// pointers it made relevant, and error recall. Computed before the call
/// is recorded in the episode log, so recall never cites the call itself.
pub fn attachments(ctx: &ToolContext, name: &str, input: &Value, outcome: &ToolOutcome) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if !outcome.is_error {
        let paths = touched_paths(&ctx.cwd, name, input);
        if !paths.is_empty() {
            parts.extend(instructions(ctx, &paths));
            if !ctx.judges_alone() {
                parts.extend(note_pointers(ctx, name, &paths));
            }
        }
    }
    if ctx.judges_alone() {
        return (!parts.is_empty()).then(|| format!("\n\n{}", parts.join("\n\n")));
    }
    parts.extend(super::recall::error_recall(ctx, name, input, outcome));
    // Keeping books and searching turn to nothing.
    if !matches!(name, "GoalUpdate" | "TodoWrite" | "ContextStatus" | "Handoff" | "MemorySearch" | "History" | "ToolSearch") {
        parts.extend(crate::in_view::touched(&ctx.session_id, &words_of(input)));
    }
    (!parts.is_empty()).then(|| format!("\n\n{}", parts.join("\n\n")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::execute_tool;
    use serde_json::json;

    #[tokio::test]
    async fn scoped_rules_and_subdirectory_instructions_load_on_first_touch() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        std::fs::create_dir_all(cwd.join(".meccha/rules")).unwrap();
        std::fs::write(cwd.join(".meccha/rules/rust.md"), "---\npaths: [\"src/**/*.rs\"]\n---\nUse thiserror for library errors.\n").unwrap();
        std::fs::write(cwd.join(".meccha/rules/always.md"), "Always format.\n").unwrap();
        assert!(is_path_scoped_file(&cwd.join(".meccha/rules/rust.md")));
        assert!(!is_path_scoped_file(&cwd.join(".meccha/rules/always.md")));
        std::fs::create_dir_all(cwd.join("src/db")).unwrap();
        std::fs::write(cwd.join("src/db/MECCHA.md"), "Migrations live in src/db/migrations.\n").unwrap();
        std::fs::write(cwd.join("src/db/pool.rs"), "pub fn pool() {}\n").unwrap();
        std::fs::write(cwd.join("README.md"), "hi\n").unwrap();
        let ctx = crate::tools::tests::test_context(cwd);
        let other = execute_tool(&ctx, "Read", &json!({"file_path": "README.md"})).await;
        assert!(!other.output.contains("[Meccha: Rule") && !other.output.contains("[Meccha: Instructions"), "{}", other.output);
        let first = execute_tool(&ctx, "Read", &json!({"file_path": "src/db/pool.rs"})).await;
        assert!(first.output.contains("[Meccha: Instructions for src/db/ (src/db/MECCHA.md), loaded because you touched src/db/pool.rs]\nMigrations live"), "{}", first.output);
        assert!(first.output.contains("[Meccha: Rule .meccha/rules/rust.md (paths: src/**/*.rs), loaded because you touched src/db/pool.rs]\nUse thiserror"), "{}", first.output);
        // Once per session.
        let again = execute_tool(&ctx, "Read", &json!({"file_path": "src/db/pool.rs"})).await;
        assert!(!again.output.contains("[Meccha: Rule") && !again.output.contains("[Meccha: Instructions"), "{}", again.output);
        assert_eq!(ctx.state.memory.loaded_instructions(&ctx.session_id).len(), 2);
        // Another agent (session) gets its own copy.
        let mut sub = ctx.clone();
        sub.session_id = "sub-1".into();
        let theirs = execute_tool(&sub, "Bash", &json!({"command": "wc -l src/db/pool.rs"})).await;
        assert!(theirs.output.contains("[Meccha: Rule .meccha/rules/rust.md"), "{}", theirs.output);
    }

    #[tokio::test]
    async fn opening_a_file_a_note_relies_on_names_the_note_once() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        std::fs::write(cwd.join("auth.rs"), "fn login() {}\n").unwrap();
        let root = super::super::project_root(cwd);
        std::fs::create_dir_all(root.join("notes")).unwrap();
        let note = notes::stamp("---\nsources: [auth.rs]\n---\n# Token rotation\n", None, cwd, super::super::Trust::Trusted, chrono::Utc::now());
        std::fs::write(root.join("notes/auth.md"), note).unwrap();
        let ctx = crate::tools::tests::test_context(cwd);
        let read = execute_tool(&ctx, "Read", &json!({"file_path": "auth.rs"})).await;
        assert!(read.output.ends_with("[Meccha: notes/auth.md covers this file; Read it if it matters here]"), "{}", read.output);
        std::fs::write(cwd.join("auth.rs"), "fn login() { changed() }\n").unwrap();
        let mut fresh = ctx.clone();
        fresh.session_id = "later".into();
        let edited = execute_tool(&fresh, "Read", &json!({"file_path": "auth.rs"})).await;
        assert!(edited.output.contains("[Meccha: notes/auth.md (stale?) covers this file"), "{}", edited.output);
        let twice = execute_tool(&fresh, "Read", &json!({"file_path": "auth.rs"})).await;
        assert!(!twice.output.contains("memory:"), "{}", twice.output);
    }
}
