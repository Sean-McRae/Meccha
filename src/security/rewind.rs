//! Rewind that covers shell commands (U11). File tools checkpoint each
//! file they change; a shell command can change any file, so before one
//! that may write, the workspace is looked over and what its files hold is
//! kept in the session directory, and afterwards every file the command
//! changed, created or deleted becomes an ordinary checkpoint. `/rewind`
//! and `/undo` then undo shell changes the same way as edits.
//!
//! How a file is kept: a copy (small ones by content, stored once), or for
//! a big one, when copies would get too large, a second name for the same
//! file (a hard link: free, and what a deleted or replaced file held stays
//! there; writing into the file itself changes both). Files git ignores are
//! covered too, but a tool that writes among them (a build, a cache) owns
//! them: they come back only from a command that did nothing but delete.
//! What cannot be brought back is a checkpoint that says so by name.
//!
//! Looking is incremental: a file whose size and modification time did not
//! change since the last look is not read again.

use crate::tools::{Checkpoint, ToolContext};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

/// Most files looked at per snapshot.
const MAX_FILES: usize = 5_000;
/// Most files looked at in the folders git ignores.
const MAX_IGNORED: usize = 2_000;
/// Longest a look into them takes.
const IGNORED_TIME: std::time::Duration = std::time::Duration::from_millis(60);
/// Up to this size a file is kept by content.
const SMALL: u64 = 4 * 1024 * 1024;
/// Most new bytes copied per snapshot.
const MAX_NEW_BYTES: u64 = 64 * 1024 * 1024;
/// Most bytes of big files a session keeps: copies, and deleted files whose
/// room on the disk only this would hold.
const MAX_BIG_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
enum Keep {
    Copy(PathBuf),
    Link(PathBuf),
    /// Not kept, and why.
    No(String),
}

#[derive(Clone, Debug, PartialEq)]
struct Seen {
    len: u64,
    modified: Option<SystemTime>,
    mode: Option<u32>,
    keep: Keep,
    place: Place,
}

/// Whose a file is.
#[derive(Clone, Debug, PartialEq)]
enum Place {
    Work,
    /// Git ignores it, in a folder it does not ignore.
    Ignored,
    /// In this ignored folder.
    Under(PathBuf),
}

/// The workspace at one moment.
#[derive(Default)]
struct Listing {
    files: HashMap<PathBuf, (std::fs::Metadata, Place)>,
    dirs: HashSet<PathBuf>,
    /// Ignored folders with too many files, and what their first level
    /// looks like.
    crowded: HashMap<PathBuf, Vec<(PathBuf, Option<SystemTime>)>>,
    /// There are more files than were looked at.
    more: bool,
    more_ignored: bool,
}

#[derive(Clone)]
struct Before {
    at: SystemTime,
    files: HashMap<PathBuf, Seen>,
    dirs: HashSet<PathBuf>,
    crowded: HashMap<PathBuf, Vec<(PathBuf, Option<SystemTime>)>>,
    more: bool,
    more_ignored: bool,
}

/// The last snapshot per workspace, so the next one only reads changes.
fn cache() -> &'static Mutex<HashMap<PathBuf, HashMap<PathBuf, Seen>>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, HashMap<PathBuf, Seen>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn pending() -> &'static Mutex<HashMap<String, Before>> {
    static PENDING: OnceLock<Mutex<HashMap<String, Before>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Ignored folders found to hold too many files: not walked again.
fn crowded() -> &'static Mutex<HashSet<PathBuf>> {
    static CROWDED: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    CROWDED.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Room for `len` more bytes of big files in this session, taken if so.
fn take_room(session_dir: &Path, len: u64) -> bool {
    static BIG: OnceLock<Mutex<HashMap<PathBuf, u64>>> = OnceLock::new();
    let mut big = BIG.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|p| p.into_inner());
    let used = big.entry(session_dir.to_path_buf()).or_default();
    let fits = used.saturating_add(len) <= MAX_BIG_BYTES;
    if fits {
        *used += len;
    }
    fits
}

fn key(ctx: &ToolContext) -> String {
    format!("{}\u{1}{}", ctx.session_dir.display(), ctx.session_id)
}

fn size(len: u64) -> String {
    match len {
        0..=999_999 => format!("{} KB", len.div_ceil(1000)),
        1_000_000..=999_999_999 => format!("{} MB", len / 1_000_000),
        _ => format!("{:.1} GB", len as f64 / 1e9),
    }
}

#[cfg(unix)]
fn mode_of(meta: &std::fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt as _;
    Some(meta.permissions().mode() & 0o7777)
}

#[cfg(not(unix))]
fn mode_of(_: &std::fs::Metadata) -> Option<u32> {
    None
}

/// The workspace's files and folders, minus `.git` and Meccha's own session
/// and config directories.
fn look(ctx: &ToolContext) -> Listing {
    let mut out = Listing::default();
    let skip = [ctx.session_dir.clone(), ctx.config_dir.clone(), ctx.cwd.join(".git")];
    let skipped = |path: &Path| skip.iter().any(|d| path.starts_with(d));
    let walker = ignore::WalkBuilder::new(&ctx.cwd).hidden(false).git_ignore(true).git_exclude(true).parents(true).follow_links(false).build();
    for entry in walker.filter_map(Result::ok) {
        let path = entry.path();
        if skipped(path) {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(path) else { continue };
        if meta.is_dir() {
            out.dirs.insert(path.to_path_buf());
        } else if meta.is_file() || meta.file_type().is_symlink() {
            if out.files.len() >= MAX_FILES {
                out.more = true;
                return out;
            }
            out.files.insert(path.to_path_buf(), (meta, Place::Work));
        }
    }
    // What the walk left out in the folders it went through is ignored.
    let mut known = crowded().lock().unwrap_or_else(|p| p.into_inner());
    let mut room = MAX_IGNORED;
    let until = std::time::Instant::now() + IGNORED_TIME;
    let mut ignored: Vec<(PathBuf, std::fs::Metadata)> = Vec::new();
    for dir in &out.dirs {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if skipped(&path) || entry.file_name() == ".git" || out.dirs.contains(&path) || out.files.contains_key(&path) {
                continue;
            }
            if let Ok(meta) = std::fs::symlink_metadata(&path) {
                ignored.push((path, meta));
            }
        }
    }
    // Single files before folders.
    ignored.sort_by(|a, b| (a.1.is_dir(), &a.0).cmp(&(b.1.is_dir(), &b.0)));
    for (path, meta) in ignored {
        if !meta.is_dir() {
            if room == 0 {
                out.more_ignored = true;
            } else if meta.is_file() || meta.file_type().is_symlink() {
                room -= 1;
                out.files.insert(path, (meta, Place::Ignored));
            }
            continue;
        }
        match if known.contains(&path) { None } else { files_under(&path, room, until) } {
            Some(files) => {
                room -= files.len();
                out.files.extend(files.into_iter().map(|(p, m)| (p, (m, Place::Under(path.clone())))));
            }
            None => {
                let mut level: Vec<_> = std::fs::read_dir(&path).into_iter().flatten().flatten().take(500).map(|e| (e.path(), e.metadata().ok().and_then(|m| m.modified().ok()))).collect();
                level.sort();
                known.insert(path.clone());
                out.crowded.insert(path, level);
            }
        }
    }
    out
}

/// Every file under `dir`, unless there are more than `most` or a slow disk
/// takes too long over them.
fn files_under(dir: &Path, most: usize, until: std::time::Instant) -> Option<Vec<(PathBuf, std::fs::Metadata)>> {
    let (mut out, mut todo, mut looked) = (Vec::new(), vec![dir.to_path_buf()], 0);
    while let Some(dir) = todo.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            looked += 1;
            if looked > most * 2 || out.len() >= most || (looked % 200 == 0 && std::time::Instant::now() > until) {
                return None;
            }
            if meta.is_dir() {
                todo.push(entry.path());
            } else if meta.is_file() || meta.file_type().is_symlink() {
                out.push((entry.path(), meta));
            }
        }
    }
    Some(out)
}

/// Keep what `path` holds.
fn keep(ctx: &ToolContext, path: &Path, meta: &std::fs::Metadata, place: &Place, new_bytes: &mut u64) -> Keep {
    if meta.file_type().is_symlink() {
        let to = std::fs::read_link(path).map(|t| t.display().to_string()).unwrap_or_default();
        return Keep::No(format!("it was a link to {to}"));
    }
    let (len, store) = (meta.len(), ctx.session_dir.join("rewind"));
    let fits = *new_bytes + len <= MAX_NEW_BYTES;
    let held = store.join("big").join(uuid::Uuid::new_v4().simple().to_string());
    // Files a tool writes by the hundred are not worth copying, unless a
    // second name cannot be had (the session is on another disk).
    if matches!(place, Place::Under(_)) && std::fs::hard_link(path, &held).is_ok() {
        return Keep::Link(held);
    }
    if len <= SMALL && fits {
        let Ok(bytes) = std::fs::read(path) else { return Keep::No("it could not be read".into()) };
        let blob = store.join("blobs").join(crate::evidence::sha256_hex(&bytes));
        if !blob.exists() {
            if std::fs::write(&blob, &bytes).is_err() {
                let _ = std::fs::remove_file(&blob);
                return Keep::No("there was no room for a copy".into());
            }
            *new_bytes += len;
            super::paths::make_private(&blob);
        }
        return Keep::Copy(blob);
    }
    if fits && take_room(&ctx.session_dir, len) {
        if std::fs::copy(path, &held).is_ok() {
            *new_bytes += len;
            super::paths::make_private(&held);
            return Keep::Copy(held);
        }
        let _ = std::fs::remove_file(&held);
    }
    match std::fs::hard_link(path, &held) {
        Ok(()) => Keep::Link(held),
        Err(_) => Keep::No(format!("there was no room for a copy ({})", size(len))),
    }
}

/// Before a shell command: keep what it may change. Read-only commands are
/// skipped; what a background one changes, and when, is not known.
pub fn before_bash(ctx: &ToolContext, input: &Value) {
    let command = input.get("command").and_then(Value::as_str).unwrap_or("");
    let background = input.get("run_in_background").and_then(Value::as_bool).unwrap_or(false);
    if command.trim().is_empty() || crate::shell::is_read_only(command) {
        return;
    }
    if background {
        let what = crate::tools::truncate_text(command.trim().lines().next().unwrap_or(""), 60);
        add(ctx, vec![aside(&ctx.cwd, format!("what `{what}` changed while it ran in the background"))]);
        return;
    }
    let store = ctx.session_dir.join("rewind");
    if ["blobs", "big"].iter().any(|d| std::fs::create_dir_all(store.join(d)).is_err()) {
        return;
    }
    let at = SystemTime::now();
    let mut cache = cache().lock().unwrap_or_else(|p| p.into_inner());
    let mut previous = cache.remove(&ctx.cwd).unwrap_or_default();
    let listing = look(ctx);
    let mut now: HashMap<PathBuf, Seen> = HashMap::new();
    let mut new_bytes = 0u64;
    let mut files: Vec<_> = listing.files.into_iter().collect();
    // Small files of the work first: they are what a rewind is about.
    files.sort_by_key(|(_, (meta, place))| (matches!(place, Place::Under(_)), *place == Place::Ignored, meta.len()));
    for (path, (meta, place)) in files {
        let (len, modified) = (meta.len(), meta.modified().ok());
        let here = |s: &&Seen| s.len == len && s.modified == modified && match &s.keep {
            Keep::Copy(b) | Keep::Link(b) => b.starts_with(&store) && b.exists(),
            // There may be room this time.
            Keep::No(_) => false,
        };
        let keep = match previous.remove(&path).as_ref().filter(here) {
            Some(seen) => seen.keep.clone(),
            None => keep(ctx, &path, &meta, &place, &mut new_bytes),
        };
        now.insert(path, Seen { len, modified, mode: mode_of(&meta), keep, place });
    }
    // A file someone else deleted meanwhile does not stay on the disk.
    let used: HashSet<PathBuf> = ctx.state.checkpoints.lock().unwrap().iter().filter_map(|c| c.backup.clone()).collect();
    for seen in previous.values() {
        if let Keep::Link(link) = &seen.keep {
            if !used.contains(link) {
                let _ = std::fs::remove_file(link);
            }
        }
    }
    cache.insert(ctx.cwd.clone(), now.clone());
    let before = Before { at, files: now, dirs: listing.dirs, crowded: listing.crowded, more: listing.more, more_ignored: listing.more_ignored };
    pending().lock().unwrap_or_else(|p| p.into_inner()).insert(key(ctx), before);
}

/// Something undoing does not bring back, beside the changes it undoes.
fn aside(path: &Path, why: String) -> Checkpoint {
    Checkpoint { path: path.to_path_buf(), existed: true, created_at: chrono::Utc::now().to_rfc3339(), during_command: true, lost: Some(why), aside: true, ..Default::default() }
}

fn add(ctx: &ToolContext, checkpoints: Vec<Checkpoint>) {
    if !checkpoints.is_empty() {
        let mut list = ctx.state.checkpoints.lock().unwrap();
        // Said once: the newest is in every span an older one is in.
        list.retain(|c| !c.aside || !checkpoints.iter().any(|n| n.aside && n.path == c.path && n.lost == c.lost));
        list.extend(checkpoints);
        drop(list);
        crate::tools::save_checkpoints(&ctx.state);
    }
}

/// What was kept of a file that is no longer what it was: where, or why
/// there is nothing.
fn kept(ctx: &ToolContext, old: &Seen, gone: bool) -> Result<PathBuf, String> {
    match &old.keep {
        Keep::Copy(copy) => Ok(copy.clone()),
        Keep::No(why) => Err(why.clone()),
        Keep::Link(link) => {
            let same = std::fs::metadata(link).is_ok_and(|m| m.len() == old.len && m.modified().ok() == old.modified);
            if same && take_room(&ctx.session_dir, old.len) {
                return Ok(link.clone());
            }
            let _ = std::fs::remove_file(link);
            Err(if same { format!("it was too big to keep ({})", size(old.len)) } else if gone { "it was written over before it was deleted".into() } else { format!("it was written over and too big to copy ({})", size(old.len)) })
        }
    }
}

/// Whether a file came to be, or got its name, after `at`.
#[cfg(unix)]
fn made_since(meta: &std::fs::Metadata, at: SystemTime) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let at = at.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    // The file system's clock runs a tick behind.
    std::time::Duration::new(meta.ctime().max(0) as u64, meta.ctime_nsec().max(0) as u32) + std::time::Duration::from_millis(10) >= at
}

#[cfg(not(unix))]
fn made_since(meta: &std::fs::Metadata, at: SystemTime) -> bool {
    meta.created().is_ok_and(|t| t >= at)
}

/// `a.csv, b.csv and 4 more`.
fn some_of(names: &[PathBuf], dir: &Path) -> String {
    let shown: Vec<String> = names.iter().take(3).map(|p| p.strip_prefix(dir).unwrap_or(p).display().to_string()).collect();
    let more = names.len() - shown.len();
    format!("{}{}", shown.join(", "), if more > 0 { format!(" and {more} more") } else { String::new() })
}

/// After a shell command: every file it changed, created or deleted becomes
/// a checkpoint, and so does what cannot be brought back. Returns how many
/// changes undoing covers.
pub fn after_bash(ctx: &ToolContext) -> usize {
    let Some(before) = pending().lock().unwrap_or_else(|p| p.into_inner()).remove(&key(ctx)) else { return 0 };
    let after = look(ctx);
    let at = chrono::Utc::now().to_rfc3339();
    let mut changes: Vec<Checkpoint> = Vec::new();
    let mut asides: Vec<Checkpoint> = Vec::new();
    let mut touched: Vec<PathBuf> = Vec::new();
    // Per ignored folder: what is gone, what is different, what is new.
    let mut under: BTreeMap<PathBuf, (Vec<PathBuf>, Vec<PathBuf>, bool)> = BTreeMap::new();
    let change = |path: &Path, old: &Seen, gone: bool| {
        let kept = kept(ctx, old, gone);
        Checkpoint { path: path.to_path_buf(), backup: kept.clone().ok(), existed: true, created_at: at.clone(), after: Some(crate::tools::fingerprint(path)), during_command: true, mode: old.mode, lost: kept.err(), ..Default::default() }
    };
    let mut paths: Vec<&PathBuf> = before.files.keys().chain(after.files.keys()).collect();
    paths.sort();
    paths.dedup();
    for path in paths {
        let Some(old) = before.files.get(path) else {
            match &after.files[path].1 {
                Place::Under(dir) => under.entry(dir.clone()).or_default().2 = true,
                Place::Ignored => {}
                // Not new, only not looked at before.
                Place::Work if (before.more || before.crowded.keys().any(|d| path.starts_with(d))) && !made_since(&after.files[path].0, before.at) => {}
                Place::Work => {
                    let made_dir = path.ancestors().skip(1).take_while(|d| !before.more && d.starts_with(&ctx.cwd) && !before.dirs.contains(*d)).last().map(Path::to_path_buf);
                    changes.push(Checkpoint { path: path.clone(), created_at: at.clone(), after: Some(crate::tools::fingerprint(path)), during_command: true, made_dir, ..Default::default() });
                }
            }
            continue;
        };
        let now = after.files.get(path).map(|(m, _)| m.clone()).or_else(|| std::fs::symlink_metadata(path).ok());
        if now.as_ref().is_some_and(|m| m.len() == old.len && m.modified().ok() == old.modified) {
            continue;
        }
        touched.push(path.clone());
        match &old.place {
            Place::Under(dir) => {
                let (gone, changed, _) = under.entry(dir.clone()).or_default();
                if now.is_none() { gone } else { changed }.push(path.clone());
            }
            Place::Ignored if now.is_some() => {
                let kept = kept(ctx, old, false);
                let why = match &kept {
                    Ok(copy) => format!("git ignores it; what it held is in {}", copy.display()),
                    Err(why) => why.clone(),
                };
                asides.push(Checkpoint { backup: kept.ok(), ..aside(path, why) });
            }
            _ => changes.push(change(path, old, now.is_none())),
        }
    }
    for dir in after.crowded.keys() {
        if !before.crowded.contains_key(dir) {
            under.entry(dir.clone()).or_default().2 = true;
        }
    }
    for (dir, (gone, changed, new)) in under {
        if changed.is_empty() && !new {
            changes.extend(gone.iter().map(|path| change(path, &before.files[path], true)));
            continue;
        }
        // A tool at work in its own folder: old and new would not fit.
        let old: Vec<PathBuf> = gone.into_iter().chain(changed).collect();
        for path in &old {
            if let Keep::Link(link) = &before.files[path].keep {
                let _ = std::fs::remove_file(link);
            }
        }
        if !old.is_empty() {
            asides.push(aside(&dir, format!("git ignores this folder, and the command wrote in it: {} changed", some_of(&old, &dir))));
        }
    }
    for (dir, level) in &before.crowded {
        if !dir.exists() {
            changes.push(Checkpoint { aside: false, ..aside(dir, "git ignores it, and it had too many files to keep".into()) });
        } else if after.crowded.get(dir) != Some(level) {
            asides.push(aside(dir, "git ignores this folder, and it has too many files to keep".into()));
        }
    }
    // A new folder with nothing in it.
    let mut empty: Vec<&PathBuf> = after.dirs.iter().filter(|d| !before.more && !before.dirs.contains(*d) && std::fs::read_dir(d).is_ok_and(|mut e| e.next().is_none())).collect();
    empty.sort();
    for dir in empty {
        let made_dir = dir.ancestors().take_while(|d| d.starts_with(&ctx.cwd) && !before.dirs.contains(*d)).last().map(Path::to_path_buf);
        changes.push(Checkpoint { path: dir.clone(), created_at: at.clone(), after: Some(crate::tools::fingerprint(dir)), during_command: true, made_dir, ..Default::default() });
    }
    if before.more {
        asides.push(aside(&ctx.cwd, format!("anything beyond the first {MAX_FILES} files here, and what git ignores: that was not looked at")));
    }
    if before.more_ignored {
        asides.push(aside(&ctx.cwd, format!("anything beyond the first {MAX_IGNORED} files git ignores here: that was not looked at")));
    }
    // Changed files are read again next time, and a second name for a big
    // file goes: deleting the file has to free the disk.
    if let Some(cached) = cache().lock().unwrap_or_else(|p| p.into_inner()).get_mut(&ctx.cwd) {
        for (path, old) in &before.files {
            if let Keep::Link(link) = &old.keep {
                if old.len > SMALL && !changes.iter().chain(&asides).any(|c| c.backup.as_ref() == Some(link)) {
                    let _ = std::fs::remove_file(link);
                    cached.remove(path);
                }
            }
        }
        for path in &touched {
            cached.remove(path);
        }
    }
    let count = changes.len();
    changes.extend(asides);
    add(ctx, changes);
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

    fn write(path: &std::path::Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    async fn bash(ctx: &crate::tools::ToolContext, command: &str) {
        let out = crate::tools::execute_tool(ctx, "Bash", &json!({"command": command})).await;
        assert!(!out.is_error, "{command}: {}", out.output);
    }

    fn workspace() -> (tempfile::TempDir, crate::tools::ToolContext) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        write(&dir.path().join(".gitignore"), b".env\nout/\nmany/\n");
        let ctx = crate::tools::tests::test_context(dir.path());
        (dir, ctx)
    }

    #[tokio::test]
    async fn big_and_ignored_files_a_command_deleted_come_back() {
        let (dir, ctx) = workspace();
        let ws = dir.path();
        let big = vec![7u8; 6 * 1024 * 1024];
        write(&ws.join("model.bin"), &big);
        write(&ws.join("huge.bin"), &vec![9u8; 70 * 1024 * 1024]);
        write(&ws.join(".env"), b"MODE=dev\n");
        write(&ws.join("out/a/result.csv"), b"1,2\n");
        write(&ws.join("run.sh"), b"#!/bin/sh\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(ws.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        bash(&ctx, "rm model.bin huge.bin .env run.sh && rm -r out && mkdir -p new/deep && echo x > new/deep/f.txt && mkdir bare").await;
        let undone = crate::tools::rewind_checkpoints(&ctx, 99).unwrap();
        assert!(undone.lost().is_empty(), "{undone}");
        assert_eq!(std::fs::read(ws.join("model.bin")).unwrap(), big);
        assert_eq!(std::fs::metadata(ws.join("huge.bin")).unwrap().len(), 70 * 1024 * 1024);
        assert_eq!(std::fs::read_to_string(ws.join(".env")).unwrap(), "MODE=dev\n");
        assert_eq!(std::fs::read_to_string(ws.join("out/a/result.csv")).unwrap(), "1,2\n");
        assert!(!ws.join("new").exists() && !ws.join("bare").exists(), "new folders go too");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(std::fs::metadata(ws.join("run.sh")).unwrap().permissions().mode() & 0o777, 0o755);
        }
    }

    #[tokio::test]
    async fn what_cannot_be_brought_back_is_named() {
        let (dir, ctx) = workspace();
        let ws = dir.path();
        write(&ws.join("a.txt"), b"one\n");
        write(&ws.join("huge.bin"), &vec![9u8; 70 * 1024 * 1024]);
        write(&ws.join(".env"), b"MODE=dev\n");
        write(&ws.join("out/old.o"), b"old");
        for n in 0..2_100 {
            write(&ws.join(format!("many/{n}")), b"");
        }
        bash(&ctx, "echo two > a.txt; echo more >> huge.bin; echo MODE=live > .env; echo new > out/old.o; echo n > out/new.o; rm -r many").await;
        let undone = crate::tools::rewind_checkpoints(&ctx, 99).unwrap();
        assert_eq!(std::fs::read_to_string(ws.join("a.txt")).unwrap(), "one\n");
        let why = |name: &str| undone.lost().iter().find(|(p, _)| *p == ws.join(name)).map(|(_, why)| why.clone()).unwrap_or_else(|| panic!("{name}: {undone}"));
        assert!(why("huge.bin").contains("written over and too big to copy (73 MB)"), "{undone}");
        assert!(why("out").contains("old.o changed"), "{undone}");
        assert!(why("many").contains("too many files"), "{undone}");
        // What it held is there to look up.
        let env = why(".env");
        assert_eq!(std::fs::read_to_string(env.rsplit(" is in ").next().unwrap()).unwrap(), "MODE=dev\n");
        assert!(undone.to_string().contains("Not brought back"), "{undone}");
        // A tool at work beside an edit is not a change of its own to undo.
        bash(&ctx, "echo three > a.txt").await;
        bash(&ctx, "echo again > out/new.o").await;
        let undone = crate::tools::undo_last_checkpoint(&ctx, false).unwrap();
        assert_eq!((undone.count(), undone.lost().len()), (1, 1), "{undone}");
        assert_eq!(std::fs::read_to_string(ws.join("a.txt")).unwrap(), "one\n");
        // What runs on in the background is named, not left out.
        super::before_bash(&ctx, &json!({"command": "make watch > log", "run_in_background": true}));
        let undone = crate::tools::rewind_checkpoints(&ctx, 1).unwrap();
        assert!(undone.lost()[0].1.contains("`make watch > log`"), "{undone}");
    }

    #[tokio::test]
    async fn a_file_beyond_what_was_looked_at_is_never_taken_for_a_new_one() {
        let (dir, ctx) = workspace();
        let ws = dir.path();
        for n in 0..super::MAX_FILES + 40 {
            write(&ws.join(format!("d{}/f{n}", n % 7)), b"");
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        // Deleting some lets the next look reach files it had not seen.
        bash(&ctx, "rm d1/f1 d2/f2 d3/f3 d4/f4 d5/f5 d6/f6; rm -r d0").await;
        let count = |d: usize| std::fs::read_dir(ws.join(format!("d{d}"))).unwrap().count();
        let before: usize = (1..7).map(count).sum();
        let undone = crate::tools::rewind_checkpoints(&ctx, 9_999).unwrap();
        assert!((1..7).map(count).sum::<usize>() >= before, "nothing was deleted");
        assert!(undone.lost().iter().any(|(_, why)| why.contains("beyond the first 5000 files")), "{:?}", undone.lost());
    }
}
