//! `ApplyPatch`: multi-file edits in the `*** Begin Patch` format that
//! OpenAI's coding models are trained on (add, delete, update and move,
//! with `@@` context lines).
//!
//! Hunks are located with decreasing strictness, as Codex does: exact
//! lines, then ignoring trailing whitespace, then ignoring surrounding
//! whitespace, then with typographic punctuation folded to ASCII. Every
//! hunk of every file must apply before anything is written; then each file
//! goes through the same write path as Edit (checkpoint, scopes) and the
//! post-edit checks.

use super::{apply_changes, rel, FileChange};
use crate::provider::ToolDef;
use crate::tools::{ToolContext, ToolOutcome};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::path::PathBuf;

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "ApplyPatch",
        "Edit, create, delete or move files with one patch in this format:\n*** Begin Patch\n*** Update File: src/app.py\n@@ def greet():\n-    print(\"Hi\")\n+    print(\"Hello\")\n*** Add File: notes.txt\n+first line\n*** Delete File: old.txt\n*** End Patch\nIn an update, lines starting with ' ' are context, '-' removed, '+' added; '@@ <line>' names a line (such as a function header) the change comes after. Give about 3 lines of context around each change. Add `*** Move to: new/path` right after an Update header to rename. Paths are relative to the working directory. Either every change applies or nothing is written.",
        json!({
            "type": "object",
            "properties": {
                "patch": {"type": "string", "description": "The whole patch, from *** Begin Patch to *** End Patch."}
            },
            "required": ["patch"]
        }),
    )
}

#[derive(Debug, Clone, PartialEq)]
pub enum Hunk {
    Add { path: String, contents: String },
    Delete { path: String },
    Update { path: String, move_to: Option<String>, chunks: Vec<Chunk> },
}

impl Hunk {
    /// The files this hunk writes (a move writes both).
    pub fn paths(&self) -> Vec<String> {
        match self {
            Hunk::Add { path, .. } | Hunk::Delete { path } => vec![path.clone()],
            Hunk::Update { path, move_to, .. } => std::iter::once(path.clone()).chain(move_to.clone()).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Chunk {
    /// `@@ <text>`: a line the change comes after.
    pub context: Option<String>,
    pub old: Vec<String>,
    pub new: Vec<String>,
    pub end_of_file: bool,
}

/// The patch text without a shell wrapper (`apply_patch <<'EOF' … EOF`)
/// or Markdown fence around it.
fn unwrap(text: &str) -> &str {
    let text = text.trim();
    let begin = text.find("*** Begin Patch");
    let end = text.rfind("*** End Patch");
    match (begin, end) {
        (Some(b), Some(e)) if e > b => &text[b..e + "*** End Patch".len()],
        (Some(b), None) => &text[b..],
        _ => text,
    }
}

pub fn parse(text: &str) -> Result<Vec<Hunk>, String> {
    let text = unwrap(text);
    let lines: Vec<&str> = text.lines().collect();
    let Some(first) = lines.first() else { return Err("the patch is empty".into()) };
    if first.trim() != "*** Begin Patch" {
        return Err("the patch must start with `*** Begin Patch`".into());
    }
    let mut hunks = Vec::new();
    let mut i = 1;
    let header = |line: &str, prefix: &str| line.trim_start().strip_prefix(prefix).map(|p| p.trim().to_string());
    while i < lines.len() {
        let line = lines[i];
        if line.trim() == "*** End Patch" {
            return if hunks.is_empty() { Err("the patch has no file sections".into()) } else { Ok(hunks) };
        }
        if line.trim().is_empty() {
            i += 1;
            continue;
        }
        if let Some(path) = header(line, "*** Add File:") {
            i += 1;
            let mut contents = String::new();
            while i < lines.len() && !lines[i].trim_start().starts_with("*** ") {
                let body = lines[i].strip_prefix('+').ok_or_else(|| format!("line {}: every line of an added file starts with '+'", i + 1))?;
                contents.push_str(body);
                contents.push('\n');
                i += 1;
            }
            hunks.push(Hunk::Add { path, contents });
        } else if let Some(path) = header(line, "*** Delete File:") {
            hunks.push(Hunk::Delete { path });
            i += 1;
        } else if let Some(path) = header(line, "*** Update File:") {
            i += 1;
            let mut move_to = None;
            if let Some(to) = lines.get(i).and_then(|l| header(l, "*** Move to:")) {
                move_to = Some(to);
                i += 1;
            }
            let mut chunks: Vec<Chunk> = Vec::new();
            let mut current: Option<Chunk> = None;
            while i < lines.len() {
                let l = lines[i];
                let trimmed = l.trim();
                if trimmed == "*** End of File" {
                    if let Some(c) = current.as_mut() {
                        c.end_of_file = true;
                    }
                    i += 1;
                    continue;
                }
                if l.trim_start().starts_with("*** ") {
                    break;
                }
                if let Some(rest) = l.strip_prefix("@@") {
                    if let Some(done) = current.take() {
                        chunks.push(done);
                    }
                    let ctx = rest.trim();
                    current = Some(Chunk { context: (!ctx.is_empty()).then(|| ctx.to_string()), ..Default::default() });
                    i += 1;
                    continue;
                }
                let chunk = current.get_or_insert_with(Chunk::default);
                if let Some(body) = l.strip_prefix('+') {
                    chunk.new.push(body.to_string());
                } else if let Some(body) = l.strip_prefix('-') {
                    chunk.old.push(body.to_string());
                } else if let Some(body) = l.strip_prefix(' ') {
                    chunk.old.push(body.to_string());
                    chunk.new.push(body.to_string());
                } else if l.is_empty() {
                    // An empty context line whose leading space was lost.
                    chunk.old.push(String::new());
                    chunk.new.push(String::new());
                } else {
                    return Err(format!("line {}: `{}` in an update must start with ' ', '+', '-' or '@@'", i + 1, crate::tools::truncate_text(l, 80)));
                }
                i += 1;
            }
            if let Some(done) = current.take() {
                chunks.push(done);
            }
            chunks.retain(|c| !(c.old.is_empty() && c.new.is_empty()));
            if chunks.is_empty() && move_to.is_none() {
                return Err(format!("`*** Update File: {path}` has no changes"));
            }
            hunks.push(Hunk::Update { path, move_to, chunks });
        } else {
            return Err(format!("line {}: expected `*** Add File:`, `*** Update File:`, `*** Delete File:` or `*** End Patch`, found `{}`", i + 1, crate::tools::truncate_text(line, 80)));
        }
    }
    // A missing End Patch is forgiven (the text was cut at the end).
    if hunks.is_empty() {
        Err("the patch has no file sections".into())
    } else {
        Ok(hunks)
    }
}

fn fold(s: &str) -> String {
    s.trim()
        .chars()
        .map(|c| match c {
            '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
            '\u{2018}'..='\u{201B}' => '\'',
            '\u{201C}'..='\u{201F}' => '"',
            '\u{00A0}' | '\u{2002}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => ' ',
            other => other,
        })
        .collect()
}

/// Where `pattern` starts in `lines` at or after `start`, trying exact,
/// trailing-whitespace, surrounding-whitespace, then folded matches.
pub fn seek(lines: &[String], pattern: &[String], start: usize, eof: bool) -> Option<usize> {
    if pattern.is_empty() {
        return Some(if eof { lines.len() } else { start });
    }
    if pattern.len() > lines.len() {
        return None;
    }
    let last = lines.len() - pattern.len();
    let from = if eof { last.max(start) } else { start };
    type Eq = fn(&str, &str) -> bool;
    let passes: [Eq; 4] = [|a, b| a == b, |a, b| a.trim_end() == b.trim_end(), |a, b| a.trim() == b.trim(), |a, b| fold(a) == fold(b)];
    for eq in passes {
        for begin in [from, start] {
            for i in begin..=last {
                if pattern.iter().enumerate().all(|(k, p)| eq(&lines[i + k], p)) {
                    return Some(i);
                }
            }
            if begin == start {
                break;
            }
        }
    }
    None
}

/// `content` with `chunks` applied.
pub fn apply_chunks(content: &str, chunks: &[Chunk]) -> Result<String, String> {
    let trailing_newline = content.ends_with('\n') || content.is_empty();
    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();
    let mut cursor = 0usize;
    let mut edits: Vec<(usize, usize, Vec<String>)> = Vec::new();
    for (n, chunk) in chunks.iter().enumerate() {
        if let Some(ctx) = &chunk.context {
            let found = seek(&lines, std::slice::from_ref(ctx), cursor, false).ok_or_else(|| format!("hunk {}: the context line `{ctx}` was not found", n + 1))?;
            cursor = found + 1;
        }
        let mut old = chunk.old.clone();
        let mut new = chunk.new.clone();
        let mut at = seek(&lines, &old, cursor, chunk.end_of_file);
        // A trailing empty line in the pattern often stands for the file's
        // final newline.
        if at.is_none() && old.last().is_some_and(|l| l.is_empty()) {
            old.pop();
            if new.last().is_some_and(|l| l.is_empty()) {
                new.pop();
            }
            at = seek(&lines, &old, cursor, chunk.end_of_file);
        }
        let at = at.ok_or_else(|| {
            let shown: Vec<&str> = old.iter().take(3).map(String::as_str).collect();
            format!("hunk {}: these lines were not found{}:\n{}", n + 1, if cursor > 0 { format!(" after line {cursor}") } else { String::new() }, shown.join("\n"))
        })?;
        edits.push((at, old.len(), new));
        cursor = at + old.len();
    }
    for (at, len, new) in edits.into_iter().rev() {
        lines.splice(at..at + len, new);
    }
    let mut out = lines.join("\n");
    if trailing_newline && !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

/// The patch in a Bash command such as `apply_patch <<'EOF' … EOF`, which
/// models trained on the shell form send.
pub fn from_shell_command(command: &str) -> Option<&str> {
    let trimmed = command.trim_start();
    let first = trimmed.split_whitespace().next()?;
    if !matches!(first, "apply_patch" | "applypatch") || !trimmed.contains("*** Begin Patch") {
        return None;
    }
    Some(trimmed)
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(run_unboxed(ctx, input))
}

async fn run_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(text) = input.get("patch").and_then(Value::as_str).or_else(|| input.get("input").and_then(Value::as_str)) else {
        return ToolOutcome::err("ApplyPatch requires 'patch': the text from *** Begin Patch to *** End Patch.");
    };
    apply(ctx, text).await
}

pub fn apply<'a>(ctx: &'a ToolContext, text: &'a str) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(apply_unboxed(ctx, text))
}

async fn apply_unboxed(ctx: &ToolContext, text: &str) -> ToolOutcome {
    let hunks = match parse(text) {
        Ok(h) => h,
        Err(err) => return ToolOutcome::err(format!("Invalid patch: {err}. Nothing was written.")),
    };
    let resolve = |p: &str| -> PathBuf { crate::config::resolve_user_path(p, &ctx.cwd) };
    let mut changes: Vec<FileChange> = Vec::new();
    let mut summary: Vec<String> = Vec::new();
    for hunk in &hunks {
        match hunk {
            Hunk::Add { path, contents } => {
                let target = resolve(path);
                let old = crate::code::read_to_string(&target).ok();
                summary.push(format!("{} {}", if old.is_some() { "M" } else { "A" }, rel(ctx, &target)));
                changes.push(FileChange { path: target, old, new: Some(contents.clone()) });
            }
            Hunk::Delete { path } => {
                let target = resolve(path);
                let Ok(old) = crate::code::read_to_string(&target) else {
                    return ToolOutcome::err(format!("Cannot delete {}: no such file. Nothing was written.", rel(ctx, &target)));
                };
                summary.push(format!("D {}", rel(ctx, &target)));
                changes.push(FileChange { path: target, old: Some(old), new: None });
            }
            Hunk::Update { path, move_to, chunks } => {
                let target = resolve(path);
                // An earlier hunk of this patch may have changed the file.
                let current = changes.iter().rev().find(|c| c.path == target).map(|c| c.new.clone());
                let old = match current {
                    Some(Some(text)) => text,
                    Some(None) => return ToolOutcome::err(format!("{} is deleted earlier in this patch. Nothing was written.", rel(ctx, &target))),
                    None => match crate::code::read_to_string(&target) {
                        Ok(text) => text,
                        Err(_) => return ToolOutcome::err(format!("Cannot update {}: no such file (use *** Add File: to create it). Nothing was written.", rel(ctx, &target))),
                    },
                };
                let new = match apply_chunks(&old, chunks) {
                    Ok(new) => new,
                    Err(err) => return ToolOutcome::err(format!("{}: {err}\nNothing was written. Read the file and send the patch again with its current text.", rel(ctx, &target))),
                };
                let (added, removed) = super::change_counts(&old, &new);
                match move_to {
                    Some(to) => {
                        let dest = resolve(to);
                        summary.push(format!("R {} → {} (+{added} −{removed})", rel(ctx, &target), rel(ctx, &dest)));
                        let dest_old = crate::code::read_to_string(&dest).ok();
                        changes.push(FileChange { path: target, old: Some(old), new: None });
                        changes.push(FileChange { path: dest, old: dest_old, new: Some(new) });
                    }
                    None => {
                        summary.push(format!("M {} (+{added} −{removed})", rel(ctx, &target)));
                        changes.push(FileChange { path: target, old: Some(old), new: Some(new) });
                    }
                }
            }
        }
    }
    // One change per path, the last state wins (a file updated twice).
    let mut merged: Vec<FileChange> = Vec::new();
    for change in changes {
        if let Some(existing) = merged.iter_mut().find(|c| c.path == change.path) {
            existing.new = change.new;
        } else {
            merged.push(change);
        }
    }
    let before_checks = super::checks::Before::capture(ctx, &merged).await;
    if let Err(err) = apply_changes(ctx, &merged) {
        return ToolOutcome::err(format!("{err} Nothing was written."));
    }
    let mut out = format!("Applied patch:\n{}", summary.join("\n"));
    let mut budget = 8_000usize;
    for change in &merged {
        if let (Some(old), Some(new)) = (&change.old, &change.new) {
            let diff = super::unified_diff(old, new, budget.max(400));
            budget = budget.saturating_sub(diff.len());
            out.push_str(&format!("\n{}\n{diff}", rel(ctx, &change.path)));
        }
    }
    let checks = before_checks.finish(ctx).await;
    if !checks.is_empty() {
        out.push('\n');
        out.push_str(&checks);
    }
    ToolOutcome::ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tests::test_context;

    #[test]
    fn parses_every_section_kind_and_shell_wrappers() {
        let text = "apply_patch <<'EOF'\n*** Begin Patch\n*** Add File: a.txt\n+one\n+two\n*** Update File: b.py\n*** Move to: c.py\n@@ def f():\n-    return 1\n+    return 2\n*** Delete File: d.txt\n*** End Patch\nEOF";
        let hunks = parse(text).unwrap();
        assert_eq!(hunks[0], Hunk::Add { path: "a.txt".into(), contents: "one\ntwo\n".into() });
        let Hunk::Update { path, move_to, chunks } = &hunks[1] else { panic!() };
        assert_eq!((path.as_str(), move_to.as_deref()), ("b.py", Some("c.py")));
        assert_eq!(chunks[0].context.as_deref(), Some("def f():"));
        assert_eq!(chunks[0].old, vec!["    return 1"]);
        assert_eq!(hunks[2], Hunk::Delete { path: "d.txt".into() });
        assert!(from_shell_command(text).is_some());
        assert!(from_shell_command("echo apply_patch").is_none());
        assert!(parse("*** Begin Patch\n*** Frobnicate: x\n*** End Patch").unwrap_err().contains("expected"));
    }

    #[test]
    fn chunks_apply_with_decreasing_strictness_and_context_anchors() {
        let file = "def a():\n    return 1\n\ndef b():\n    return 1\n";
        let chunk = Chunk { context: Some("def b():".into()), old: vec!["    return 1".into()], new: vec!["    return 2".into()], end_of_file: false };
        assert_eq!(apply_chunks(file, &[chunk]).unwrap(), "def a():\n    return 1\n\ndef b():\n    return 2\n");
        // Trailing spaces and typographic quotes in the file still match.
        let file = "say(\u{201C}hi\u{201D})   \nnext\n";
        let chunk = Chunk { old: vec!["say(\"hi\")".into()], new: vec!["say(\"hello\")".into()], ..Default::default() };
        assert_eq!(apply_chunks(file, &[chunk]).unwrap(), "say(\"hello\")\nnext\n");
        let missing = Chunk { old: vec!["nope".into()], new: vec![], ..Default::default() };
        assert!(apply_chunks("x\n", &[missing]).unwrap_err().contains("not found"));
    }

    #[tokio::test]
    async fn a_patch_writes_all_files_or_none_and_can_be_undone() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        std::fs::write(dir.path().join("keep.txt"), "a\nb\nc\n").unwrap();
        std::fs::write(dir.path().join("gone.txt"), "bye\n").unwrap();
        let bad = "*** Begin Patch\n*** Update File: keep.txt\n@@\n-b\n+B\n*** Update File: keep.txt\n@@\n-zzz\n+y\n*** End Patch";
        let out = apply(&ctx, bad).await;
        assert!(out.is_error && out.output.contains("Nothing was written"), "{}", out.output);
        assert_eq!(crate::code::read_to_string(dir.path().join("keep.txt")).unwrap(), "a\nb\nc\n");
        let good = "*** Begin Patch\n*** Update File: keep.txt\n@@\n a\n-b\n+B\n c\n*** Add File: new/x.txt\n+hello\n*** Delete File: gone.txt\n*** End Patch";
        let out = apply(&ctx, good).await;
        assert!(!out.is_error, "{}", out.output);
        assert!(out.output.contains("M keep.txt (+1 −1)") && out.output.contains("A new/x.txt") && out.output.contains("D gone.txt"), "{}", out.output);
        assert_eq!(crate::code::read_to_string(dir.path().join("keep.txt")).unwrap(), "a\nB\nc\n");
        assert_eq!(crate::code::read_to_string(dir.path().join("new/x.txt")).unwrap(), "hello\n");
        assert!(!dir.path().join("gone.txt").exists());
        crate::tools::rewind_checkpoints(&ctx, 3).unwrap();
        assert_eq!(crate::code::read_to_string(dir.path().join("keep.txt")).unwrap(), "a\nb\nc\n");
        assert!(dir.path().join("gone.txt").exists() && !dir.path().join("new/x.txt").exists());
    }
}
