//! `Checkpoint`: the model's own undo. Every write through Meccha's tools
//! is checkpointed per file already; this lists them, diffs a file against
//! how it was before this session, and restores (one file, the last N
//! writes, or back to a numbered checkpoint). `save` and `restore` with a
//! name snapshot the whole workspace (shell changes included) in the
//! session's shadow repository (see `snapshot.rs`), for trying a risky
//! approach and backing out.

use super::{apply_changes, rel, str_arg, FileChange};
use crate::provider::ToolDef;
use crate::tools::{ToolContext, ToolOutcome};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Prefix of the snapshots this tool names, apart from the harness's own.
const PREFIX: &str = "save-";

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "Checkpoint",
        "Your own undo for this session. list: the files you changed (each write is checkpointed, and what each command changed, in git too) and saved snapshots. diff: how a file (or every changed file) differs from before this session. restore: put back one file (file_path) as it was before this session, undo the last `count` changes, or return to a saved snapshot (name). save: snapshot the whole workspace now, shell changes included, under a name, before trying something risky. Restores are themselves undoable.",
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["list", "diff", "restore", "save"]},
                "file_path": {"type": "string", "description": "diff/restore: one file."},
                "count": {"type": "integer", "minimum": 1, "description": "restore: undo this many of the most recent writes."},
                "name": {"type": "string", "description": "save/restore: a workspace snapshot's name."}
            },
            "required": ["action"]
        }),
    )
}

/// A change to a file, which it can name and compare.
fn is_file(change: &crate::tools::Checkpoint) -> bool {
    change.lost.is_none() && !change.git && !change.folder
}

/// Each changed file's state before this session's first write to it:
/// `Some(text)`, or `None` when the session created it.
fn originals(ctx: &ToolContext) -> BTreeMap<PathBuf, Option<String>> {
    let checkpoints = ctx.state.checkpoints.lock().unwrap();
    let mut out = BTreeMap::new();
    for c in checkpoints.iter().filter(|c| is_file(c)) {
        out.entry(c.path.clone()).or_insert_with(|| if c.existed { c.backup.as_ref().and_then(|b| crate::code::read_to_string(b).ok()) } else { None });
    }
    out
}

fn snapshot_name(raw: &str) -> String {
    let clean: String = raw.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).collect();
    format!("{PREFIX}{clean}")
}

/// Save the workspace under `name`, as the tool does, for the harness.
pub fn save(session_dir: &std::path::Path, cwd: &std::path::Path, name: &str) -> anyhow::Result<String> {
    crate::snapshot::take(session_dir, cwd, &snapshot_name(name))
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(run_unboxed(ctx, input))
}

async fn run_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let action = str_arg(input, "action").unwrap_or("list");
    let file = str_arg(input, "file_path").map(|p| crate::config::resolve_user_path(p, &ctx.cwd));
    match action {
        "list" => list(ctx),
        "diff" => {
            if let Some(name) = str_arg(input, "name") {
                return snapshot_diff(ctx, name, file.as_ref());
            }
            diff(ctx, file.as_ref())
        }
        "save" => {
            let Some(name) = str_arg(input, "name") else { return ToolOutcome::err("save needs 'name'.") };
            match save(&ctx.session_dir, &ctx.cwd, name) {
                Ok(commit) => ToolOutcome::ok(format!("Saved the workspace as `{name}` ({}). Restore with action=restore, name={name}.", &commit[..commit.len().min(10)])),
                Err(err) => ToolOutcome::err(format!("Could not save a snapshot: {err}")),
            }
        }
        "restore" => {
            if let Some(name) = str_arg(input, "name") {
                return restore_snapshot(ctx, name, input);
            }
            if let Some(path) = file {
                return restore_file(ctx, path).await;
            }
            let Some(count) = input.get("count").and_then(Value::as_u64) else {
                return ToolOutcome::err("restore needs file_path, count or name.");
            };
            let count = count.clamp(1, 10_000) as usize;
            let undone: Vec<PathBuf> = {
                let list = ctx.state.checkpoints.lock().unwrap();
                let newest = crate::tools::newest_changes(&list, count);
                list.iter().rev().take(newest).filter(|c| is_file(c)).map(|c| c.path.clone()).collect()
            };
            if let Err(err) = super::guard_protected(ctx, "Checkpoint", input, &undone.iter().map(PathBuf::as_path).collect::<Vec<_>>()) {
                return ToolOutcome::err(err);
            }
            match crate::tools::rewind_checkpoints(ctx, count) {
                Ok(report) => ToolOutcome::ok(report.to_string()),
                Err(err) => ToolOutcome::err(format!("Restore failed: {err}")),
            }
        }
        other => ToolOutcome::err(format!("Unknown Checkpoint action '{other}' (list, diff, restore, save).")),
    }
}

fn list(ctx: &ToolContext) -> ToolOutcome {
    let writes: Vec<(PathBuf, bool)> = ctx.state.checkpoints.lock().unwrap().iter().filter(|c| is_file(c)).map(|c| (c.path.clone(), c.existed)).collect();
    let mut out = String::new();
    if writes.is_empty() {
        out.push_str("No file writes this session.");
    } else {
        let mut per_file: BTreeMap<PathBuf, usize> = BTreeMap::new();
        for (path, _) in &writes {
            *per_file.entry(path.clone()).or_default() += 1;
        }
        let originals = originals(ctx);
        out.push_str(&format!("{} writes to {} files this session (newest last):", writes.len(), per_file.len()));
        for (path, n) in &per_file {
            let now = crate::code::read_to_string(path).ok();
            let state = match (originals.get(path).cloned().flatten(), now) {
                (None, Some(_)) => "created".to_string(),
                (Some(_), None) => "deleted".to_string(),
                (Some(before), Some(now)) => {
                    let (added, removed) = super::change_counts(&before, &now);
                    if added + removed == 0 { "back as it was".to_string() } else { format!("+{added} −{removed}") }
                }
                (None, None) => "created, then removed".to_string(),
            };
            out.push_str(&format!("\n{} ({n} write{}, {state})", rel(ctx, path), if *n == 1 { "" } else { "s" }));
        }
        let recent: Vec<String> = writes.iter().rev().take(5).map(|(p, _)| rel(ctx, p)).collect();
        out.push_str(&format!("\nMost recent writes: {}. restore with count=N undoes the last N.", recent.join(", ")));
    }
    let in_git = ctx.state.checkpoints.lock().unwrap().iter().filter(|c| c.git).count();
    if in_git > 0 {
        out.push_str(&format!("\n{in_git} command{} changed branches, commits or what is staged; restore with count takes that back in its turn.", if in_git == 1 { "" } else { "s" }));
    }
    match crate::snapshot::list(&ctx.session_dir, &ctx.cwd, PREFIX) {
        Ok(saved) if !saved.is_empty() => {
            out.push_str("\nSaved snapshots: ");
            out.push_str(&saved.iter().map(|(n, c)| format!("{} ({})", n.trim_start_matches(PREFIX), &c[..c.len().min(10)])).collect::<Vec<_>>().join(", "));
        }
        _ => {}
    }
    ToolOutcome::ok(out)
}

fn diff(ctx: &ToolContext, file: Option<&PathBuf>) -> ToolOutcome {
    let originals = originals(ctx);
    if originals.is_empty() {
        return ToolOutcome::ok("No file writes this session.");
    }
    let targets: Vec<(&PathBuf, &Option<String>)> = match file {
        Some(path) => match originals.get_key_value(path) {
            Some(entry) => vec![entry],
            None => return ToolOutcome::ok(format!("{} was not changed through Meccha's tools this session.", rel(ctx, path))),
        },
        None => originals.iter().collect(),
    };
    let mut out = String::new();
    let mut budget = 12_000usize;
    for (path, before) in targets {
        let now = crate::code::read_to_string(path).unwrap_or_default();
        let before_text = before.clone().unwrap_or_default();
        if before_text == now && before.is_some() {
            continue;
        }
        let diff = super::unified_diff(&before_text, &now, budget.max(500));
        budget = budget.saturating_sub(diff.len());
        let label = match (before.is_some(), path.exists()) {
            (false, true) => " (created this session)",
            (true, false) => " (deleted)",
            _ => "",
        };
        out.push_str(&format!("{}{label}\n{diff}\n", rel(ctx, path)));
    }
    if out.is_empty() {
        return ToolOutcome::ok("Every file changed this session is back as it was.");
    }
    ToolOutcome::ok(out.trim_end().to_string())
}

async fn restore_file(ctx: &ToolContext, path: PathBuf) -> ToolOutcome {
    let originals = originals(ctx);
    let Some(before) = originals.get(&path) else {
        return ToolOutcome::err(format!("{} was not changed through Meccha's tools this session; nothing to restore.", rel(ctx, &path)));
    };
    let now = crate::code::read_to_string(&path).ok();
    if now == *before {
        return ToolOutcome::ok(format!("{} is already as it was before this session.", rel(ctx, &path)));
    }
    let change = FileChange { path: path.clone(), old: now, new: before.clone() };
    if let Err(err) = apply_changes(ctx, std::slice::from_ref(&change)) {
        return ToolOutcome::err(err);
    }
    let what = if before.is_some() { "restored to how it was before this session" } else { "removed (it was created this session)" };
    ToolOutcome::ok(format!("{} {what}. This restore is itself a checkpoint: restore count=1 undoes it.", rel(ctx, &path)))
}

fn find_snapshot(ctx: &ToolContext, name: &str) -> Result<String, String> {
    let wanted = snapshot_name(name);
    let saved = crate::snapshot::list(&ctx.session_dir, &ctx.cwd, PREFIX).map_err(|e| e.to_string())?;
    saved.into_iter().rev().find(|(n, _)| *n == wanted).map(|(_, c)| c).ok_or_else(|| format!("No saved snapshot named `{name}`; list shows the saved ones."))
}

fn snapshot_diff(ctx: &ToolContext, name: &str, file: Option<&PathBuf>) -> ToolOutcome {
    let commit = match find_snapshot(ctx, name) {
        Ok(c) => c,
        Err(err) => return ToolOutcome::err(err),
    };
    let relative = file.map(|p| meccha_sys::path::shown(p.strip_prefix(&ctx.cwd).unwrap_or(p)));
    match crate::snapshot::changes_since(&ctx.session_dir, &ctx.cwd, &commit, relative.as_deref()) {
        Ok(text) if text.trim().is_empty() => ToolOutcome::ok(format!("No changes since `{name}`.")),
        Ok(text) => ToolOutcome::ok(format!("Changes since `{name}`:\n{}", text.trim_end())),
        Err(err) => ToolOutcome::err(format!("Could not diff against `{name}`: {err}")),
    }
}

fn restore_snapshot(ctx: &ToolContext, name: &str, input: &Value) -> ToolOutcome {
    let commit = match find_snapshot(ctx, name) {
        Ok(c) => c,
        Err(err) => return ToolOutcome::err(err),
    };
    // The files the restore would change (`M\tpath`, `R100\told\tnew`).
    let changed: Vec<PathBuf> = crate::snapshot::changes_since(&ctx.session_dir, &ctx.cwd, &commit, None)
        .unwrap_or_default()
        .lines()
        .flat_map(|line| line.split('\t').skip(1).map(|p| ctx.cwd.join(p)).collect::<Vec<_>>())
        .collect();
    if let Err(err) = super::guard_protected(ctx, "Checkpoint", input, &changed.iter().map(PathBuf::as_path).collect::<Vec<_>>()) {
        return ToolOutcome::err(err);
    }
    // The state being left is saved too, so the restore can be undone.
    let undo = format!("before-restore-{name}");
    let saved_undo = crate::snapshot::take(&ctx.session_dir, &ctx.cwd, &snapshot_name(&undo)).is_ok();
    match crate::snapshot::restore(&ctx.session_dir, &ctx.cwd, &commit) {
        Ok(restored) => {
            // Read-before-edit records no longer describe the files.
            ctx.state.read_files.lock().unwrap().clear();
            ToolOutcome::ok(format!(
                "Workspace restored to `{name}`: {}.{} Read files again before editing them.",
                restored.summary(),
                if saved_undo { format!(" The state before the restore was saved as `{undo}`.") } else { String::new() }
            ))
        }
        Err(err) => ToolOutcome::err(format!("Restore failed: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::execute_tool;
    use crate::tools::tests::test_context;

    #[tokio::test]
    async fn lists_diffs_and_restores_this_sessions_writes() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        std::fs::write(dir.path().join("a.txt"), "one\ntwo\n").unwrap();
        execute_tool(&ctx, "Read", &json!({"file_path": "a.txt"})).await;
        execute_tool(&ctx, "Edit", &json!({"file_path": "a.txt", "old_string": "two", "new_string": "three"})).await;
        execute_tool(&ctx, "Write", &json!({"file_path": "b.txt", "content": "new\n"})).await;
        let listed = run(&ctx, &json!({"action": "list"})).await;
        assert!(listed.output.contains("2 writes to 2 files") && listed.output.contains("a.txt (1 write, +1 −1)") && listed.output.contains("b.txt (1 write, created)"), "{}", listed.output);
        let diff = run(&ctx, &json!({"action": "diff", "file_path": "a.txt"})).await;
        assert!(diff.output.contains("-two\n+three"), "{}", diff.output);
        let restored = run(&ctx, &json!({"action": "restore", "file_path": "a.txt"})).await;
        assert!(!restored.is_error, "{}", restored.output);
        assert_eq!(crate::code::read_to_string(dir.path().join("a.txt")).unwrap(), "one\ntwo\n");
        // The restore is undoable, and count undoes recent writes.
        run(&ctx, &json!({"action": "restore", "count": 1})).await;
        assert_eq!(crate::code::read_to_string(dir.path().join("a.txt")).unwrap(), "one\nthree\n");
        let removed = run(&ctx, &json!({"action": "restore", "file_path": "b.txt"})).await;
        assert!(removed.output.contains("removed (it was created this session)") && !dir.path().join("b.txt").exists(), "{}", removed.output);
    }

    #[tokio::test]
    async fn saves_and_restores_workspace_snapshots() {
        if crate::code::find_executable("git").is_none() {
            eprintln!("skipping: no git");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let mut ctx = test_context(&work);
        ctx.session_dir = dir.path().join("session");
        std::fs::write(work.join("a.txt"), "before").unwrap();
        let saved = run(&ctx, &json!({"action": "save", "name": "try 1"})).await;
        assert!(!saved.is_error, "{}", saved.output);
        std::fs::write(work.join("a.txt"), "after").unwrap();
        std::fs::write(work.join("junk.txt"), "x").unwrap();
        let diff = run(&ctx, &json!({"action": "diff", "name": "try 1"})).await;
        assert!(diff.output.contains("M\ta.txt") && diff.output.contains("A\tjunk.txt"), "{}", diff.output);
        let restored = run(&ctx, &json!({"action": "restore", "name": "try 1"})).await;
        assert!(!restored.is_error, "{}", restored.output);
        assert_eq!(crate::code::read_to_string(work.join("a.txt")).unwrap(), "before");
        assert!(!work.join("junk.txt").exists());
        let listed = run(&ctx, &json!({"action": "list"})).await.output;
        assert!(listed.contains("Saved snapshots: ") && listed.contains("try-1 ("), "{listed}");
        assert!(listed.contains("before-restore-try-1"), "{listed}");
        assert!(run(&ctx, &json!({"action": "restore", "name": "nope"})).await.is_error);
    }
}
