//! Rewind that covers shell commands (U11). File tools checkpoint each
//! file they change; a shell command can change any file, so before one
//! that may write, the workspace's files (tracked and untracked, ignored
//! ones skipped, bounded) are snapshotted into a content store in the
//! session directory, and afterwards every file the command changed,
//! created or deleted becomes an ordinary checkpoint. `/rewind` and
//! `/undo` then undo shell changes the same way as edits.
//!
//! Snapshots are incremental: a file whose size and modification time did
//! not change since the last one is not read again, and identical contents
//! are stored once.

use crate::tools::{Checkpoint, ToolContext};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

/// Most files looked at per snapshot.
const MAX_FILES: usize = 5_000;
/// Largest file kept (bigger ones are not restorable).
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Most new bytes stored per snapshot.
const MAX_NEW_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
struct Seen {
    len: u64,
    modified: Option<SystemTime>,
    /// Where the content is kept; `None` when too big to keep.
    blob: Option<PathBuf>,
}

/// The last snapshot per workspace, so the next one only reads changes.
fn cache() -> &'static Mutex<HashMap<PathBuf, HashMap<PathBuf, Seen>>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, HashMap<PathBuf, Seen>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn pending() -> &'static Mutex<HashMap<String, HashMap<PathBuf, Seen>>> {
    static PENDING: OnceLock<Mutex<HashMap<String, HashMap<PathBuf, Seen>>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

fn key(ctx: &ToolContext) -> String {
    format!("{}\u{1}{}", ctx.session_dir.display(), ctx.session_id)
}

/// The files a snapshot covers: the workspace's, minus ignored ones,
/// `.git`, and Meccha's own session and config directories.
fn workspace_files(ctx: &ToolContext) -> Vec<(PathBuf, std::fs::Metadata)> {
    let mut out = Vec::new();
    let skip_dirs = [ctx.session_dir.clone(), ctx.config_dir.clone(), ctx.cwd.join(".git")];
    let walker = ignore::WalkBuilder::new(&ctx.cwd).hidden(false).git_ignore(true).git_exclude(true).parents(true).follow_links(false).build();
    for entry in walker.filter_map(Result::ok) {
        let path = entry.path();
        if skip_dirs.iter().any(|d| path.starts_with(d)) {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(path) else { continue };
        if !meta.is_file() {
            continue;
        }
        out.push((path.to_path_buf(), meta));
        if out.len() >= MAX_FILES {
            break;
        }
    }
    out
}

/// Before a shell command: snapshot what it may change. Read-only and
/// background commands are skipped.
pub fn before_bash(ctx: &ToolContext, input: &Value) {
    let command = input.get("command").and_then(Value::as_str).unwrap_or("");
    let background = input.get("run_in_background").and_then(Value::as_bool).unwrap_or(false);
    if background || command.trim().is_empty() || crate::shell::is_read_only(command) {
        return;
    }
    let blobs = ctx.session_dir.join("rewind").join("blobs");
    if std::fs::create_dir_all(&blobs).is_err() {
        return;
    }
    let mut cache = cache().lock().unwrap_or_else(|p| p.into_inner());
    let previous = cache.remove(&ctx.cwd).unwrap_or_default();
    let mut now: HashMap<PathBuf, Seen> = HashMap::new();
    let mut new_bytes = 0u64;
    for (path, meta) in workspace_files(ctx) {
        let modified = meta.modified().ok();
        let len = meta.len();
        if let Some(seen) = previous.get(&path).filter(|s| s.len == len && s.modified == modified && s.blob.as_ref().is_none_or(|b| b.exists())) {
            now.insert(path, seen.clone());
            continue;
        }
        let blob = if len <= MAX_FILE_BYTES && new_bytes + len <= MAX_NEW_BYTES {
            std::fs::read(&path).ok().and_then(|bytes| {
                let blob = blobs.join(crate::evidence::sha256_hex(&bytes));
                if !blob.exists() {
                    new_bytes += bytes.len() as u64;
                    std::fs::write(&blob, &bytes).ok()?;
                    super::paths::make_private(&blob);
                }
                Some(blob)
            })
        } else {
            None
        };
        now.insert(path, Seen { len, modified, blob });
    }
    cache.insert(ctx.cwd.clone(), now.clone());
    pending().lock().unwrap_or_else(|p| p.into_inner()).insert(key(ctx), now);
}

/// After a shell command: every file it changed, created or deleted
/// becomes a checkpoint (restorable when its old content was kept).
/// Returns how many.
pub fn after_bash(ctx: &ToolContext) -> usize {
    let Some(before) = pending().lock().unwrap_or_else(|p| p.into_inner()).remove(&key(ctx)) else { return 0 };
    let after: HashMap<PathBuf, std::fs::Metadata> = workspace_files(ctx).into_iter().collect();
    let at = chrono::Utc::now().to_rfc3339();
    let mut checkpoints: Vec<Checkpoint> = Vec::new();
    let mut paths: Vec<&PathBuf> = before.keys().chain(after.keys()).collect();
    paths.sort();
    paths.dedup();
    for path in paths {
        let old = before.get(path);
        let new = after.get(path);
        match (old, new) {
            (Some(old), Some(meta)) if old.len == meta.len() && old.modified == meta.modified().ok() => {}
            (Some(old), _) => {
                if let Some(blob) = &old.blob {
                    checkpoints.push(Checkpoint { path: path.clone(), backup: Some(blob.clone()), existed: true, created_at: at.clone(), after: Some(crate::tools::fingerprint(path)), during_command: true });
                }
            }
            (None, Some(_)) => checkpoints.push(Checkpoint { path: path.clone(), backup: None, existed: false, created_at: at.clone(), after: Some(crate::tools::fingerprint(path)), during_command: true }),
            (None, None) => {}
        }
    }
    // Changed files are read again next time.
    if let Some(cached) = cache().lock().unwrap_or_else(|p| p.into_inner()).get_mut(&ctx.cwd) {
        for checkpoint in &checkpoints {
            cached.remove(&checkpoint.path);
        }
    }
    let count = checkpoints.len();
    ctx.state.checkpoints.lock().unwrap().extend(checkpoints);
    if count > 0 {
        crate::tools::save_checkpoints(&ctx.state);
    }
    count
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    // Nothing says who wrote a file while a command ran: undoing one always
    // leaves a copy, so what the person saved meanwhile is never lost.
    #[tokio::test]
    async fn undoing_what_changed_during_a_command_keeps_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        for d in ["a", "b"] {
            std::fs::create_dir_all(ws.join(d)).unwrap();
            std::fs::write(ws.join(d).join("notes.md"), "before\n").unwrap();
        }
        let ctx = crate::tools::tests::test_context(ws);
        // The writes stand for an editor saving while the command runs.
        let command = "echo mine-a >> a/notes.md; echo mine-b >> b/notes.md; echo mine > mine.txt";
        let out = crate::tools::execute_tool(&ctx, "Bash", &json!({"command": command})).await;
        assert!(!out.is_error, "{}", out.output);
        let undone = crate::tools::rewind_checkpoints(&ctx, 3).unwrap();
        assert_eq!(undone.count(), 3, "{undone}");
        assert!(!ws.join("mine.txt").exists());
        assert_eq!(std::fs::read_to_string(ws.join("a/notes.md")).unwrap(), "before\n");
        let mut kept: Vec<(String, String)> = undone
            .copies
            .iter()
            .map(|(path, copy)| (path.strip_prefix(ws).unwrap().display().to_string(), std::fs::read_to_string(copy).unwrap()))
            .collect();
        kept.sort();
        let expect = [("a/notes.md", "before\nmine-a\n"), ("b/notes.md", "before\nmine-b\n"), ("mine.txt", "mine\n")];
        assert_eq!(kept, expect.map(|(p, c)| (p.to_string(), c.to_string())));
    }

    #[tokio::test]
    async fn u11_rewind_undoes_what_a_shell_command_changed_created_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        std::fs::write(ws.join("keep.txt"), "original\n").unwrap();
        std::fs::write(ws.join("gone.txt"), "will be deleted\n").unwrap();
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::write(ws.join("src/lib.rs"), "fn a() {}\n").unwrap();
        let ctx = crate::tools::tests::test_context(ws);
        let command = "printf 'clobbered\\n' > keep.txt && rm gone.txt && touch made.txt";
        let out = crate::tools::execute_tool(&ctx, "Bash", &json!({"command": command})).await;
        assert!(!out.is_error, "{}", out.output);
        assert!(ws.join("made.txt").exists() && !ws.join("gone.txt").exists());
        assert_eq!(ctx.state.checkpoints.lock().unwrap().len(), 3);
        let report = crate::tools::rewind_checkpoints(&ctx, 3).unwrap().to_string();
        assert!(report.contains("Rewound 3"), "{report}");
        assert_eq!(std::fs::read_to_string(ws.join("keep.txt")).unwrap(), "original\n");
        assert_eq!(std::fs::read_to_string(ws.join("gone.txt")).unwrap(), "will be deleted\n");
        assert!(!ws.join("made.txt").exists());
        assert_eq!(std::fs::read_to_string(ws.join("src/lib.rs")).unwrap(), "fn a() {}\n");
        // Read-only commands take no snapshot.
        let out = crate::tools::execute_tool(&ctx, "Bash", &json!({"command": "cat keep.txt"})).await;
        assert!(!out.is_error);
        assert!(ctx.state.checkpoints.lock().unwrap().is_empty());
    }
}
