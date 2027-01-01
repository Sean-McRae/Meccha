//! Rewind that covers shell commands (U11). File tools checkpoint each
//! file they change; a shell command can change any file, so before one
//! that may write, the workspace's files (tracked, untracked and ignored
//! ones, bounded) are snapshotted into a content store in the session
//! directory, and afterwards every file the command changed, created or
//! deleted becomes an ordinary checkpoint. `/rewind` and `/undo` then undo
//! shell changes the same way as edits.
//!
//! Snapshots are incremental: a file whose size and modification time did
//! not change since the last one is not read again, and identical contents
//! are stored once. A file too large to read each time gets a second name in
//! the store instead (a hard link, or a clone where the disk can): that
//! costs nothing and brings it back when it was deleted or replaced, though
//! not when it was written over in place. Folders git ignores are kept that
//! way too while they are small. Whatever cannot be brought back is a
//! checkpoint that says so (`lost`), and is named when the person rewinds.
//!
//! A command waits for this, so it ends after a second, with what the command
//! names first; the next command goes on where it ended. In the home folder,
//! where all the person owns lies and every program writes, only what the
//! command names is kept. Of keys, passwords and browser profiles there is
//! never a copy.
//!
//! What git keeps beside the files (branches, what is staged, a merge under
//! way) is one checkpoint more: see [`git`].

pub(crate) mod git;

use crate::tools::{Checkpoint, ToolContext};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// Most files looked at per snapshot.
const MAX_FILES: usize = 5_000;
/// Largest file whose content is read and kept.
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Most new bytes stored per snapshot.
const MAX_NEW_BYTES: u64 = 64 * 1024 * 1024;
/// Most bytes of large files a session keeps, and never more than a tenth
/// of what is free: clearing a disk must clear it.
const MAX_LARGE_BYTES: u64 = 1024 * 1024 * 1024;
/// Most files in ignored folders that are kept (a larger one is mostly
/// something a program makes again), and the longest a look at them takes.
const MAX_IGNORED: usize = 2_000;
const IGNORED_TIME: Duration = Duration::from_millis(60);
/// How long a command waits for its snapshot. What it names itself is kept
/// all the same.
const TIME: Duration = Duration::from_millis(900);
/// Second names of files too large to read are in folders called this, and
/// are themselves called `<device>-<inode>-<modified>-<length>`.
const LINKS: &str = "links-";

/// Who may read, write and run a file, where the disk says it in a number.
fn mode_of(meta: &Metadata) -> u32 {
    #[cfg(unix)]
    return std::os::unix::fs::MetadataExt::mode(meta) & 0o7777;
    #[cfg(not(unix))]
    {
        let _ = meta;
        0
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Seen {
    len: u64,
    modified: Option<SystemTime>,
    mode: u32,
    /// Where the content is kept, or why it is not.
    blob: Result<PathBuf, String>,
}

impl Seen {
    fn new(meta: &Metadata, blob: Result<PathBuf, String>) -> Seen {
        Seen { len: meta.len(), modified: meta.modified().ok(), mode: mode_of(meta), blob }
    }

    fn is(&self, meta: &Metadata) -> bool {
        self.len == meta.len() && self.modified == meta.modified().ok()
    }

    /// The same content, and a copy that can give back who may use it.
    fn only_mode_changed(&self, meta: &Metadata) -> bool {
        self.is(meta) && self.mode != mode_of(meta) && self.blob.is_ok()
    }
}

/// A folder git ignores, as it was before a command.
struct Ignored {
    folder: PathBuf,
    files: Vec<(PathBuf, Seen)>,
    /// It held too many files to list: what its first level looked like.
    crowded: Option<Vec<(PathBuf, Option<SystemTime>)>>,
}

struct Snapshot {
    files: HashMap<PathBuf, Seen>,
    dirs: HashSet<PathBuf>,
    ignored: Vec<Ignored>,
    /// Not all there is was looked at.
    cut: bool,
    /// What undoing does not cover, in words.
    rest: Vec<String>,
    /// Only these were looked at, not the whole folder.
    only: Option<Vec<PathBuf>>,
    at: SystemTime,
    git: Option<git::Before>,
    had_git: bool,
}

/// The longest a look takes now.
fn time() -> Duration {
    #[cfg(test)]
    return tests::TIME.with(std::cell::Cell::get);
    #[cfg(not(test))]
    TIME
}

/// The last snapshot per workspace, so the next one only reads changes.
fn cache() -> &'static Mutex<HashMap<PathBuf, HashMap<PathBuf, Seen>>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, HashMap<PathBuf, Seen>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn pending() -> &'static Mutex<HashMap<String, Snapshot>> {
    static PENDING: OnceLock<Mutex<HashMap<String, Snapshot>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

fn key(ctx: &ToolContext) -> String {
    format!("{}\u{1}{}", ctx.session_dir.display(), ctx.session_id)
}

/// The data of a file or a link (which is not followed).
fn file_at(path: &Path) -> Option<Metadata> {
    std::fs::symlink_metadata(path).ok().filter(|m| m.is_file() || m.is_symlink())
}

pub(crate) fn size(len: u64) -> String {
    match len {
        0..=999_999 => format!("{} KB", len.div_ceil(1000)),
        1_000_000..=999_999_999 => format!("{} MB", len / 1_000_000),
        _ => format!("{:.1} GB", len as f64 / 1e9),
    }
}

/// Room for `len` more bytes of large files in this session, taken if so.
fn take_room(ctx: &ToolContext, len: u64) -> bool {
    static LARGE: OnceLock<Mutex<HashMap<PathBuf, u64>>> = OnceLock::new();
    let free = crate::daemon::janitor::free_mib(&ctx.session_dir).unwrap_or(0) * (1024 * 1024 / 10);
    let mut large = LARGE.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|p| p.into_inner());
    let used = large.entry(ctx.session_dir.clone()).or_default();
    let fits = used.saturating_add(len) <= MAX_LARGE_BYTES.min(free);
    if fits {
        *used += len;
    }
    fits
}

#[derive(Default)]
struct Walk {
    files: Vec<(PathBuf, Metadata)>,
    dirs: HashSet<PathBuf>,
    /// Folders git ignores.
    ignored: Vec<PathBuf>,
    seen: HashSet<PathBuf>,
    /// There are more files than are looked at.
    cut: bool,
    /// The time was over first.
    late: bool,
    /// It was to go through the home folder.
    home: bool,
}

/// Meccha's own folders are not the person's work.
fn own(ctx: &ToolContext) -> [PathBuf; 2] {
    [ctx.session_dir.clone(), ctx.config_dir.clone()]
}

impl Walk {
    fn file(&mut self, path: PathBuf, meta: Metadata) {
        if self.seen.insert(path.clone()) {
            self.files.push((path, meta));
        }
    }

    /// All below `root`, minus `.git` and Meccha's own folders.
    fn below(&mut self, root: &Path, own: &[PathBuf; 2], until: Instant) {
        if crate::config::is_home_or_above(root) {
            self.home = true;
            return;
        }
        let skipped = |path: &Path| own.iter().any(|d| path.starts_with(d)) || path.file_name().is_some_and(|n| n == ".git");
        let not = own.clone();
        let walker = ignore::WalkBuilder::new(root)
            .hidden(false)
            .git_ignore(true)
            .git_exclude(true)
            .parents(true)
            .follow_links(false)
            .filter_entry(move |e| e.file_name() != ".git" && !not.iter().any(|d| e.path().starts_with(d)))
            .build();
        let mut dirs: Vec<PathBuf> = Vec::new();
        for entry in walker.filter_map(Result::ok) {
            if Instant::now() > until {
                self.late = true;
                return;
            }
            let path = entry.into_path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            if meta.is_dir() {
                self.dirs.insert(path.clone());
                dirs.push(path);
            } else if meta.is_file() || meta.is_symlink() {
                if self.files.len() >= MAX_FILES {
                    self.cut = true;
                    return;
                }
                self.file(path, meta);
            }
        }
        // What the walk passed over is what git ignores.
        for dir in &dirs {
            for path in std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()) {
                if Instant::now() > until {
                    self.late = true;
                    return;
                }
                if self.seen.contains(&path) || self.dirs.contains(&path) || skipped(&path) {
                    continue;
                }
                match std::fs::symlink_metadata(&path) {
                    Ok(meta) if meta.is_dir() => self.ignored.push(path),
                    Ok(meta) if meta.is_file() || meta.is_symlink() => self.file(path, meta),
                    _ => {}
                }
            }
        }
        self.ignored.sort();
        self.ignored.dedup();
    }

    /// One place a command names: a file, or a folder with what is in it.
    fn place(&mut self, path: &Path, own: &[PathBuf; 2], until: Instant) {
        if own.iter().any(|d| path.starts_with(d)) {
            return;
        }
        // The folders around it are the person's, whatever comes into them.
        for dir in path.ancestors().skip(1).filter(|d| d.is_dir()) {
            self.dirs.insert(dir.to_path_buf());
        }
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() => self.below(path, own, until),
            Ok(meta) if meta.is_file() || meta.is_symlink() => self.file(path.to_path_buf(), meta),
            _ => {}
        }
    }

    /// What was not looked at, in words.
    fn rest(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.cut {
            out.push(format!("anything beyond the first {MAX_FILES} files here, and what git ignores: that was not looked at"));
        }
        if self.late {
            out.push("what could not be looked at within a second, as this folder is large or its disk slow".to_string());
        }
        out
    }
}

/// What a command names of what it changes.
#[derive(Default)]
struct Named {
    places: Vec<PathBuf>,
    /// It changes nothing else.
    all: bool,
}

fn named(command: &str, cwd: &Path) -> Named {
    use crate::shell::reach::Act;
    let reach = crate::shell::reach::reach(command, cwd);
    // As the walk spells it: a place comes with its links followed.
    let real = meccha_sys::path::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let spelled = |path: &Path| path.strip_prefix(&real).map_or_else(|_| path.to_path_buf(), |rel| if rel.as_os_str().is_empty() { cwd.to_path_buf() } else { cwd.join(rel) });
    let mut out = Named { places: Vec::new(), all: !reach.cut };
    for step in &reach.steps {
        let words = step.certain();
        let touches: Vec<_> = step.touches().into_iter().filter(|(act, _)| *act != Act::Read).collect();
        let reads = touches.is_empty() && words.as_ref().is_some_and(|w| crate::shell::is_read_only(&crate::shell::quoted(w)));
        let moves = matches!(step.program.as_str(), "mv" | "cp") && words.as_ref().is_some_and(|w| !w.iter().any(|w| w.starts_with("--"))) && touches.iter().all(|(_, place)| place.sure && place.contents.is_empty());
        let says_all = reads || moves || step.plain();
        out.all &= says_all;
        for (act, place) in &touches {
            for path in place.paths.iter().chain(&place.contents) {
                // A folder that is there and keeps what is in it: `mkdir -p`
                // on it, `rm` without its option, and `cp a Downloads/`,
                // where the file in it is named too.
                let stays = match step.program.as_str() {
                    "mkdir" | "touch" | "rm" | "rmdir" | "unlink" => *act != Act::DeleteTree,
                    _ => *act == Act::Write && touches.iter().any(|(_, p)| p.paths.iter().any(|q| q.parent() == Some(path.as_path()))),
                };
                if !(stays && path.is_dir()) {
                    out.places.push(spelled(path));
                }
            }
        }
        // Removing or moving a link is about the link, not what it leads to.
        if matches!(step.program.as_str(), "rm" | "mv" | "unlink") {
            for word in words.iter().flatten().skip(1).filter(|w| !w.starts_with('-')) {
                let links = step.dirs.paths.iter().map(|dir| crate::config::resolve_user_path(word, dir));
                out.places.extend(links.filter(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_symlink())));
            }
        }
        // Any other program works in the folder it was started in.
        if !says_all {
            out.places.extend(step.dirs.paths.iter().map(|dir| spelled(dir)));
        }
    }
    out.places.sort();
    out.places.dedup();
    out
}

/// Give the file a second name in `dir`, or a clone where the disk can.
fn second_name(path: &Path, meta: &Metadata, dir: &Path) -> Option<PathBuf> {
    let modified = meta.modified().ok()?.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_nanos();
    let (id, _) = meccha_sys::fs::identity(path)?;
    let name = dir.join(format!("{:x}-{:x}-{modified}-{}", id.device, id.file, meta.len()));
    if name.exists() {
        return Some(name);
    }
    std::fs::create_dir_all(dir).ok()?;
    (clone_file(path, &name) || std::fs::hard_link(path, &name).is_ok()).then_some(name)
}

/// A copy that shares its blocks until one of the two changes.
#[cfg(target_os = "linux")]
pub(crate) fn clone_file(from: &Path, to: &Path) -> bool {
    use std::os::unix::{fs::OpenOptionsExt as _, io::AsRawFd as _};
    use std::sync::atomic::{AtomicBool, Ordering};
    static CANNOT: AtomicBool = AtomicBool::new(false);
    if CANNOT.load(Ordering::Relaxed) {
        return false;
    }
    let done = std::fs::File::open(from).and_then(|from| {
        let copy = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(to)?;
        // SAFETY: both descriptors are open and ours.
        let cloned = unsafe { libc::ioctl(copy.as_raw_fd(), libc::FICLONE as _, from.as_raw_fd()) } == 0;
        if cloned {
            copy.set_modified(from.metadata()?.modified()?)?;
        }
        Ok(cloned)
    });
    if !matches!(done, Ok(true)) {
        let _ = std::fs::remove_file(to);
        CANNOT.store(true, Ordering::Relaxed);
    }
    matches!(done, Ok(true))
}

#[cfg(not(target_os = "linux"))]
fn clone_file(_: &Path, _: &Path) -> bool {
    false
}

fn is_link(blob: &Path) -> bool {
    blob.parent().and_then(Path::file_name).is_some_and(|n| n.to_string_lossy().starts_with(LINKS))
}

/// Whether `blob` still holds what it was kept for. A second name shows
/// what was written into the file since, so it says itself what it held.
pub fn holds(blob: &Path) -> bool {
    let Some(meta) = file_at(blob) else { return false };
    if !is_link(blob) {
        return true;
    }
    let modified = meta.modified().ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
    blob.file_name().is_some_and(|n| n.to_string_lossy().ends_with(&format!("-{modified}-{}", meta.len())))
}

/// Put `blob` back at `path`.
pub fn put_back(blob: &Path, path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if !is_link(blob) {
        return std::fs::copy(blob, path).map(|_| ());
    }
    if file_at(path).is_some() && file_at(blob).is_some() {
        // The same file under both names: copying would empty it.
        let file = |path: &Path| meccha_sys::fs::identity(path).map(|(id, _)| id);
        if file(path) == file(blob) {
            return Ok(());
        }
        std::fs::remove_file(path)?;
    }
    std::fs::hard_link(blob, path).or_else(|_| std::fs::copy(blob, path).map(|_| ()))
}

fn links_dir(ctx: &ToolContext) -> PathBuf {
    ctx.session_dir.join("rewind").join(format!("{LINKS}{}", ctx.session_id))
}

/// Before a shell command: snapshot what it may change. Read-only ones are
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
    let blobs = ctx.session_dir.join("rewind").join("blobs");
    if std::fs::create_dir_all(&blobs).is_err() {
        return;
    }
    crate::daemon::janitor::copies::hold(&ctx.session_dir);
    let links = links_dir(ctx);
    let at = SystemTime::now();
    // Not held while files are read: a helper's command would wait for it.
    let previous = cache().lock().unwrap_or_else(|p| p.into_inner()).get(&ctx.cwd).cloned().unwrap_or_default();
    let mut now: HashMap<PathBuf, Seen> = HashMap::new();
    let mut new_bytes = 0u64;
    let (began, own) = (Instant::now(), own(ctx));
    let until = began + time();
    let Named { places, all } = named(command, &ctx.cwd);
    let mut walk = Walk::default();
    let home = crate::config::is_home_or_above(&ctx.cwd);
    let only = home.then(|| places.clone());
    if home {
        places.iter().for_each(|place| walk.place(place, &own, until));
    } else {
        // The rest of the time is for reading what it finds.
        walk.below(&ctx.cwd, &own, began + time() * 3 / 4);
        if walk.cut || walk.late {
            for path in places.iter().filter(|p| p.starts_with(&ctx.cwd) && !own.iter().any(|d| p.starts_with(d))) {
                if let Some(meta) = file_at(path).filter(|_| !walk.ignored.iter().any(|d| path.starts_with(d))) {
                    walk.file(path.clone(), meta);
                }
            }
        }
    }
    let mut rest = walk.rest();
    if home && (!all || walk.home) {
        rest.push("what else a command changes here: this is the home folder, where every program writes, so only the files and folders a command names are kept".to_string());
    }
    let Walk { mut files, mut dirs, ignored, cut, late, .. } = walk;
    // What the command names, then small ones first: they are what a rewind
    // is mostly about.
    let places_named: HashSet<&PathBuf> = places.iter().collect();
    files.sort_by_key(|(path, meta)| (!places_named.contains(path), meta.len()));
    for (path, meta) in files {
        let len = meta.len();
        let fits = new_bytes + len <= MAX_NEW_BYTES;
        if super::egress::private_place(&path.to_string_lossy()) {
            now.insert(path, Seen::new(&meta, Err("it holds keys, passwords or a browser's data, and no copy is made of those".to_string())));
            continue;
        }
        if let Some(seen) = previous.get(&path).filter(|s| s.is(&meta) && s.blob.as_ref().is_ok_and(|b| holds(b))) {
            now.insert(path, seen.clone());
            continue;
        }
        if !places_named.contains(&path) && Instant::now() > until {
            now.insert(path, Seen::new(&meta, Err("there was no time to copy it before the command".to_string())));
            continue;
        }
        let mut read = || {
            std::fs::read(&path).ok().and_then(|bytes| {
                let blob = blobs.join(crate::evidence::sha256_hex(&bytes));
                if !blob.exists() {
                    new_bytes += bytes.len() as u64;
                    std::fs::write(&blob, &bytes).ok()?;
                    super::paths::make_private(&blob);
                }
                Some(blob)
            })
        };
        let blob = if meta.is_symlink() {
            Err(format!("it was a link to {}", std::fs::read_link(&path).unwrap_or_default().display()))
        } else if len <= MAX_FILE_BYTES && fits {
            read().ok_or_else(|| "there was no copy of it".to_string())
        } else {
            // A copy also brings back what is written over in place.
            let copied = (len <= MAX_NEW_BYTES && fits && take_room(ctx, len)).then(|| blobs.join(uuid::Uuid::new_v4().simple().to_string())).filter(|copy| {
                let done = clone_file(&path, copy) || std::fs::copy(&path, copy).is_ok();
                if !done {
                    let _ = std::fs::remove_file(copy);
                }
                done
            });
            if let Some(copy) = &copied {
                new_bytes += len;
                super::paths::make_private(copy);
            }
            copied.or_else(|| second_name(&path, &meta, &links)).ok_or_else(|| format!("it was too big to copy ({})", size(len)))
        };
        now.insert(path, Seen::new(&meta, blob));
    }
    let (mut left, until) = (MAX_IGNORED, Instant::now() + IGNORED_TIME);
    let mut ignored: Vec<Ignored> = ignored.into_iter().map(|folder| ignored_folder(folder, &links, &mut left, until)).collect();
    let git = git::before(&ctx.cwd, &links);
    let had_git = git.is_some() || git::Repo::of(&ctx.cwd).is_some();
    if had_git && git.is_none() {
        rest.push("branches, commits and what is staged in git: this repository keeps them in a way that is not read here".to_string());
    }
    // Its own folder is what this command is about: the history is in it.
    if let Some(dir) = git.as_ref().filter(|git| git.repo.dir.ends_with(".git") && git.is_deleted_by(command, &ctx.cwd)).map(|git| git.repo.dir.clone()) {
        // Git knows a repository by folders that may be empty.
        dirs.extend(walkdir::WalkDir::new(&dir).into_iter().flatten().filter(|e| e.file_type().is_dir()).map(|e| e.into_path()));
        let mut no_end = usize::MAX;
        ignored.push(ignored_folder(dir, &links, &mut no_end, Instant::now() + time()));
    }
    cache().lock().unwrap_or_else(|p| p.into_inner()).insert(ctx.cwd.clone(), now.clone());
    pending().lock().unwrap_or_else(|p| p.into_inner()).insert(key(ctx), Snapshot { files: now, dirs, ignored, cut: cut || late, rest, only, at, git, had_git });
}

fn ignored_folder(folder: PathBuf, links: &Path, left: &mut usize, until: Instant) -> Ignored {
    let mut files: Vec<(PathBuf, Metadata)> = Vec::new();
    for entry in walkdir::WalkDir::new(&folder).into_iter().flatten().filter(|e| !e.file_type().is_dir()) {
        if files.len() >= *left || (files.len() % 200 == 199 && Instant::now() > until) {
            return Ignored { files: Vec::new(), crowded: Some(first_level(&folder)), folder };
        }
        files.extend(entry.metadata().ok().map(|meta| (entry.into_path(), meta)));
    }
    *left -= files.len();
    // The first that cannot be linked (another disk) speaks for the rest.
    let mut can = true;
    let files = files.into_iter().map(|(path, meta)| {
        let blob = if can && meta.is_file() && !super::egress::private_place(&path.to_string_lossy()) { second_name(&path, &meta, links) } else { None };
        can &= blob.is_some() || !meta.is_file() || super::egress::private_place(&path.to_string_lossy());
        let seen = Seen::new(&meta, blob.ok_or_else(|| "git ignores it, and there was no copy of it".to_string()));
        (path, seen)
    });
    Ignored { files: files.collect(), crowded: None, folder }
}

fn first_level(folder: &Path) -> Vec<(PathBuf, Option<SystemTime>)> {
    let mut out: Vec<_> = std::fs::read_dir(folder).into_iter().flatten().flatten().take(500).map(|e| (e.path(), e.metadata().ok().and_then(|m| m.modified().ok()))).collect();
    out.sort();
    out
}

/// Something undoing does not bring back, beside the changes it undoes.
fn aside(path: &Path, why: String) -> Checkpoint {
    Checkpoint { path: path.to_path_buf(), existed: true, created_at: chrono::Utc::now().to_rfc3339(), during_command: true, lost: Some(why), aside: true, ..Default::default() }
}

fn add(ctx: &ToolContext, checkpoints: Vec<Checkpoint>) {
    if checkpoints.is_empty() {
        return;
    }
    let mut list = ctx.state.checkpoints.lock().unwrap();
    // Said once: the newest is in every span an older one is in.
    list.retain(|c| !c.aside || !checkpoints.iter().any(|n| n.aside && n.path == c.path && n.lost == c.lost));
    list.extend(checkpoints);
    drop(list);
    crate::tools::save_checkpoints(&ctx.state);
}

fn file_or_dir_gone(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

/// What was kept of a file that is no longer what it was, or why nothing.
fn kept(ctx: &ToolContext, old: &Seen, gone: bool) -> Result<PathBuf, String> {
    let blob = old.blob.clone()?;
    if !holds(&blob) {
        return Err(if gone { "it was written over before it was deleted".into() } else { format!("it was written over and too big to copy ({})", size(old.len)) });
    }
    let size_here = only_here(&blob);
    if size_here == 0 || take_room(ctx, size_here) { Ok(blob) } else { Err(format!("it was too big to keep ({})", size(old.len))) }
}

/// `a.csv, b.csv and 4 more`.
fn some_of(names: &[&Path], dir: &Path) -> String {
    let shown: Vec<String> = names.iter().take(3).map(|p| p.strip_prefix(dir).unwrap_or(p).display().to_string()).collect();
    let more = names.len() - shown.len();
    format!("{}{}", shown.join(", "), if more > 0 { format!(" and {more} more") } else { String::new() })
}

/// After a shell command: every file it changed, created or deleted
/// becomes a checkpoint, and so does what cannot be brought back. Returns
/// how many changes undoing covers.
pub fn after_bash(ctx: &ToolContext) -> usize {
    let Some(mut before) = pending().lock().unwrap_or_else(|p| p.into_inner()).remove(&key(ctx)) else { return 0 };
    let (repo, git) = match before.git.take() {
        Some(git) => (Some(git.repo.clone()), git.after()),
        None => Default::default(),
    };
    let at = chrono::Utc::now().to_rfc3339();
    let mut changes: Vec<Checkpoint> = Vec::new();
    let mut asides: Vec<Checkpoint> = Vec::new();
    let change = |path: &Path, old: &Seen, kept: Result<PathBuf, String>| Checkpoint { path: path.to_path_buf(), backup: kept.clone().ok(), existed: true, created_at: at.clone(), after: Some(crate::tools::fingerprint(path)), during_command: true, mode: Some(old.mode), lost: kept.err(), ..Default::default() };
    // The topmost folder that came with a new one goes with it.
    let came_with = |path: &Path| path.ancestors().take_while(|d| *d != ctx.cwd && !before.cut && !before.dirs.contains(*d)).last().map(Path::to_path_buf);
    let mut paths: Vec<&PathBuf> = before.files.keys().collect();
    paths.sort();
    for path in paths {
        let (old, new) = (&before.files[path], file_at(path));
        if !new.as_ref().is_some_and(|meta| old.is(meta) && !old.only_mode_changed(meta)) {
            changes.push(change(path, old, kept(ctx, old, new.is_none())));
        }
    }
    let repo_dir = repo.as_ref().map(|repo| repo.dir.as_path());
    for Ignored { folder, files, crowded } in &before.ignored {
        let mut stays: Vec<&Path> = Vec::new();
        for (path, old) in files {
            match file_at(path) {
                Some(meta) if old.is(&meta) => {}
                Some(_) => stays.push(path),
                None => match kept(ctx, old, true) {
                    Ok(blob) => changes.push(change(path, old, Ok(blob))),
                    Err(_) => stays.push(path),
                },
            }
        }
        // What git wrote in its own folder has a checkpoint of its own.
        if repo_dir == Some(folder.as_path()) {
            if crowded.is_some() && !folder.exists() {
                changes.push(Checkpoint { aside: false, ..aside(folder, "the history of this repository: it had too many files to keep".into()) });
            }
            continue;
        }
        if !stays.is_empty() {
            asides.push(aside(folder, format!("git ignores this folder, and the command wrote in it: {} changed", some_of(&stays, folder))));
        }
        match crowded {
            Some(_) if !folder.exists() => changes.push(Checkpoint { aside: false, ..aside(folder, "git ignores it, and it had too many files to keep".into()) }),
            Some(level) if *level != first_level(folder) => asides.push(aside(folder, "git ignores this folder, and it has too many files to keep".into())),
            _ => {}
        }
    }
    if let Some(repo) = &repo {
        let dot_git = repo.top.join(".git");
        if git.gone && !before.ignored.iter().any(|i| i.folder == repo.dir) {
            changes.push(Checkpoint { aside: false, ..aside(&dot_git, "the history of this repository: the command did not say that it deletes it, so its files were not kept".into()) });
        }
        if let Some(record) = &git.record {
            let blob = ctx.session_dir.join("rewind").join("blobs").join(crate::evidence::sha256_hex(record));
            if std::fs::write(&blob, record).is_ok() {
                super::paths::make_private(&blob);
                if repo.top != ctx.cwd && git::other_commit(record) {
                    asides.push(aside(&repo.top, "the files of this repository outside the folder Meccha works in".into()));
                }
                // Before the files: undone one by one, they come first.
                changes.insert(0, Checkpoint { path: dot_git.clone(), backup: Some(blob), existed: true, created_at: at.clone(), during_command: true, git: true, ..Default::default() });
            }
        }
        asides.extend(git.rest.into_iter().map(|why| aside(&dot_git, why)));
    } else if !before.had_git && git::Repo::of(&ctx.cwd).is_some_and(|new| new.top == ctx.cwd) {
        asides.push(aside(&ctx.cwd.join(".git"), "the repository made here: it stays, with what was committed in it".into()));
    }
    let (own, until) = (own(ctx), Instant::now() + time());
    let mut after = Walk::default();
    match &before.only {
        Some(places) => places.iter().for_each(|place| after.place(place, &own, until)),
        None => after.below(&ctx.cwd, &own, until),
    }
    let mut rest = before.rest.clone();
    rest.extend(after.rest().into_iter().filter(|why| !before.rest.contains(why)));
    let mut created: Vec<(PathBuf, Metadata)> = after.files.into_iter().filter(|(path, _)| !before.files.contains_key(path)).collect();
    created.sort_by(|a, b| a.0.cmp(&b.0));
    for (path, meta) in created {
        // Not looked at before, or ignored until now, is not new.
        let unseen = before.cut || before.ignored.iter().any(|i| path.starts_with(&i.folder));
        if unseen && !meta.created().is_ok_and(|t| t >= before.at) {
            continue;
        }
        let made_dir = path.parent().and_then(came_with);
        changes.push(Checkpoint { after: Some(crate::tools::fingerprint(&path)), path, created_at: at.clone(), during_command: true, made_dir, ..Default::default() });
    }
    // A new folder with nothing in it.
    let known = |d: &Path| before.cut || before.dirs.contains(d) || before.ignored.iter().any(|i| d.starts_with(&i.folder));
    let mut empty: Vec<&PathBuf> = after.dirs.iter().filter(|d| !known(d) && std::fs::read_dir(d).is_ok_and(|mut e| e.next().is_none())).collect();
    empty.sort();
    for dir in empty {
        changes.push(Checkpoint { path: dir.clone(), created_at: at.clone(), after: Some(crate::tools::fingerprint(dir)), during_command: true, made_dir: came_with(dir), ..Default::default() });
    }
    // A folder that was deleted with nothing in it: no file brings it back.
    let mut gone: Vec<&PathBuf> = before.dirs.iter().filter(|d| d.starts_with(&ctx.cwd) && !after.dirs.contains(*d) && file_or_dir_gone(d)).collect();
    gone.sort();
    let comes_back: HashSet<&Path> = changes.iter().filter(|c| c.existed && c.lost.is_none()).flat_map(|c| c.path.ancestors().skip(1)).collect();
    // What was in a folder follows right after it.
    let bare: Vec<Checkpoint> = gone
        .iter()
        .enumerate()
        .filter(|(n, d)| !comes_back.contains(d.as_path()) && !gone.get(n + 1).is_some_and(|next| next.starts_with(d)))
        .map(|(_, d)| Checkpoint { path: (*d).clone(), existed: true, created_at: at.clone(), during_command: true, folder: true, ..Default::default() })
        .collect();
    changes.extend(bare);
    asides.extend(rest.into_iter().map(|why| aside(&ctx.cwd, why)));
    // Changed files are read again next time.
    if let Some(cached) = cache().lock().unwrap_or_else(|p| p.into_inner()).get_mut(&ctx.cwd) {
        for change in &changes {
            cached.remove(&change.path);
        }
    }
    let count = changes.len();
    changes.extend(asides);
    add(ctx, changes);
    // A second name nothing needs goes, so that deleting the file later
    // frees its space.
    let used: HashSet<PathBuf> = ctx.state.checkpoints.lock().unwrap().iter().filter_map(|c| c.backup.clone()).collect();
    let all = before.files.values().chain(before.ignored.iter().flat_map(|i| i.files.iter().map(|(_, seen)| seen)));
    for blob in all.filter_map(|seen| seen.blob.as_ref().ok()).filter(|b| is_link(b) && !used.contains(*b)) {
        let _ = std::fs::remove_file(blob);
    }
    count
}

/// What deleting `blob` gives back.
pub(crate) fn frees(blob: &Path) -> u64 {
    if is_link(blob) { only_here(blob) } else { file_at(blob).map_or(0, |m| m.len()) }
}

/// The bytes that `blob` alone keeps from being freed.
fn only_here(blob: &Path) -> u64 {
    if !is_link(blob) {
        return 0;
    }
    file_at(blob).filter(|_| meccha_sys::fs::identity(blob).is_some_and(|(_, names)| names == 1)).map_or(0, |m| m.len())
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use std::cell::Cell;
    use std::time::{Duration, Instant};

    thread_local! {
        /// Long enough for a slow test machine, where a test does not say.
        pub(super) static TIME: Cell<Duration> = const { Cell::new(Duration::from_secs(30)) };
    }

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
            .map(|(path, copy)| (meccha_sys::path::shown(path.strip_prefix(ws).unwrap()), std::fs::read_to_string(copy).unwrap()))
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

    // Undoing brings back folders with nothing in them, and who may use a file.
    #[tokio::test]
    async fn empty_folders_and_permissions_come_back_too() {
        let (dir, ctx) = workspace();
        let ws = dir.path();
        std::fs::create_dir_all(ws.join("in/box")).unwrap();
        std::fs::create_dir_all(ws.join("in/tray")).unwrap();
        write(&ws.join("in/tray/letter.txt"), b"dear\n");
        write(&ws.join("run.sh"), b"#!/bin/sh\n");
        #[cfg(unix)]
        std::fs::set_permissions(ws.join("run.sh"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        bash(&ctx, "rm -r in && chmod 444 run.sh").await;
        assert!(!ws.join("in").exists());
        let undone = crate::tools::rewind_checkpoints(&ctx, 99).unwrap();
        assert!(undone.lost().is_empty() && undone.kept().is_empty(), "{undone}");
        assert!(ws.join("in/box").is_dir() && ws.join("in/tray/letter.txt").exists(), "{undone}");
        #[cfg(unix)]
        assert_eq!(super::mode_of(&std::fs::metadata(ws.join("run.sh")).unwrap()), 0o755);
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
        assert_eq!(std::fs::read_to_string(ws.join(".env")).unwrap(), "MODE=dev\n");
        assert!(why("huge.bin").contains("written over and too big to copy (73 MB)"), "{undone}");
        assert!(why("out").contains("old.o changed"), "{undone}");
        assert!(why("many").contains("too many files"), "{undone}");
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

    // Deleting beside other changes in an ignored folder, and files that are
    // no longer ignored: what can come back does, and nothing old is deleted.
    #[tokio::test]
    async fn an_ignored_folder_gets_back_what_was_deleted_and_never_counts_as_new() {
        let (dir, ctx) = workspace();
        let ws = dir.path();
        write(&ws.join("out/a.csv"), b"1,2\n");
        write(&ws.join("out/b.csv"), b"3,4\n");
        bash(&ctx, "rm out/a.csv; echo 9 > out/b.csv").await;
        let undone = crate::tools::rewind_checkpoints(&ctx, 99).unwrap();
        assert_eq!(std::fs::read_to_string(ws.join("out/a.csv")).unwrap(), "1,2\n");
        assert!(undone.lost().iter().any(|(p, why)| p.ends_with("out") && why.contains("b.csv changed; 1 deleted file came back beside that: if something is built there, build it again from clean")), "{undone}");
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        bash(&ctx, "echo many/ > .gitignore").await;
        crate::tools::rewind_checkpoints(&ctx, 99).unwrap();
        assert!(ws.join("out/a.csv").exists() && ws.join("out/b.csv").exists());
        assert!(std::fs::read_to_string(ws.join(".gitignore")).unwrap().contains("out/"));
    }

    #[tokio::test]
    async fn what_cannot_be_undone_is_known_after_a_resume_and_a_link_is_never_emptied() {
        let (dir, ctx) = workspace();
        let ws = dir.path();
        crate::tools::open_checkpoints(&ctx.state, &ctx.session_dir);
        super::add(&ctx, vec![super::aside(&ws.join("film.mov"), "too large".into())]);
        ctx.state.checkpoints.lock().unwrap().clear();
        crate::tools::open_checkpoints(&ctx.state, &ctx.session_dir);
        assert!(crate::tools::rewind_checkpoints(&ctx, 1).unwrap().to_string().contains("film.mov"));
        let links = super::links_dir(&ctx);
        std::fs::create_dir_all(&links).unwrap();
        std::fs::write(ws.join("a"), "whole").unwrap();
        let link = links.join("a");
        std::fs::hard_link(ws.join("a"), &link).unwrap();
        super::put_back(&link, &ws.join("a")).unwrap();
        assert_eq!(std::fs::read_to_string(ws.join("a")).unwrap(), "whole");
        // The person wrote into the file since: that is not what was kept.
        assert!(!super::holds(&link));
    }

    /// Every file Meccha keeps of a session, read.
    fn copies(ctx: &crate::tools::ToolContext) -> Vec<String> {
        let kept = walkdir::WalkDir::new(ctx.session_dir.join("rewind")).into_iter().flatten().filter(|e| e.file_type().is_file());
        kept.map(|e| String::from_utf8_lossy(&std::fs::read(e.path()).unwrap()).into_owned()).collect()
    }

    // The person's whole home is the working folder, and other programs write
    // in it: a command starts at once, what it names can be undone, nobody
    // else's change is taken for its own, and nothing private is copied.
    #[tokio::test]
    async fn in_a_home_folder_only_what_a_command_names_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        crate::config::stands_for_home(ws);
        for n in 0..3_000 {
            write(&ws.join(format!("Documents/d{}/f{n}.txt", n % 40)), format!("private letter {n}").as_bytes());
        }
        write(&ws.join(".ssh/id_ed25519"), b"PRIVATE KEY");
        write(&ws.join(".netrc"), b"PRIVATE LOGIN");
        write(&ws.join("notes.txt"), b"milk\n");
        write(&ws.join("a.txt"), b"a\n");
        write(&ws.join("work/shop/cart.js"), b"old\n");
        write(&ws.join("work/shop/build.sh"), b"echo new > cart.js; echo made > made.js\n");
        let ctx = crate::tools::tests::test_context(ws);
        let (stop, others) = (std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)), ws.join("Documents"));
        let done = stop.clone();
        let program = std::thread::spawn(move || {
            for n in 0.. {
                if done.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                let _ = std::fs::write(others.join("d1/f1.txt"), format!("private letter, changed {n}"));
                let _ = std::fs::write(others.join(format!("other-{}.html", n % 50)), "x");
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let began = Instant::now();
        super::before_bash(&ctx, &json!({"command": "open-a-program chrome"}));
        super::after_bash(&ctx);
        println!("a command in a home folder waits {:?}", began.elapsed());
        assert!(began.elapsed() < Duration::from_millis(500), "{:?}", began.elapsed());
        assert!(copies(&ctx).is_empty());
        let asides = ctx.state.checkpoints.lock().unwrap().clone();
        assert!(asides.len() == 1 && asides[0].aside && asides[0].lost.as_ref().unwrap().contains("home folder"), "{asides:?}");
        ctx.state.checkpoints.lock().unwrap().clear();
        // All it does is named: undone whole, with nothing left to say.
        bash(&ctx, "rm notes.txt && mv a.txt b.txt && mkdir -p new/deep && echo x > new/deep/f.txt").await;
        let undone = crate::tools::rewind_checkpoints(&ctx, 99).unwrap();
        assert!(undone.lost().is_empty(), "{undone}");
        assert_eq!((std::fs::read_to_string(ws.join("notes.txt")).unwrap(), std::fs::read_to_string(ws.join("a.txt")).unwrap()), ("milk\n".into(), "a\n".into()));
        assert!(!ws.join("b.txt").exists() && !ws.join("new").exists() && ws.join("Documents/d1").exists());
        // A project in it is covered like any other.
        bash(&ctx, "cd work/shop && sh build.sh").await;
        assert_eq!(std::fs::read_to_string(ws.join("work/shop/cart.js")).unwrap(), "new\n");
        crate::tools::rewind_checkpoints(&ctx, 99).unwrap();
        assert!(std::fs::read_to_string(ws.join("work/shop/cart.js")).unwrap() == "old\n" && !ws.join("work/shop/made.js").exists() && ws.join("work/shop/build.sh").exists());
        // A key is not copied, not even when it is named, and that is said.
        ctx.state.checkpoints.lock().unwrap().clear();
        bash(&ctx, "rm .ssh/id_ed25519 .netrc").await;
        let undone = crate::tools::rewind_checkpoints(&ctx, 99).unwrap();
        assert!(undone.lost().len() == 2 && undone.lost().iter().all(|(_, why)| why.contains("no copy is made of those")), "{undone}");
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        program.join().unwrap();
        let kept = copies(&ctx);
        assert!(kept.len() < 10 && !kept.iter().any(|text| text.contains("private") || text.contains("PRIVATE")), "{kept:?}");
    }

    #[tokio::test]
    async fn no_folder_has_its_keys_copied_and_a_project_keeps_its_own_values() {
        let (dir, ctx) = workspace();
        let ws = dir.path();
        write(&ws.join(".aws/credentials"), b"PRIVATE");
        write(&ws.join("AppData/Local/Google/Chrome/User Data/Default/Cookies"), b"PRIVATE");
        write(&ws.join("src/google/chrome/tab.js"), b"tab\n");
        write(&ws.join(".env"), b"MODE=dev\n");
        bash(&ctx, "rm -r .aws AppData src .env").await;
        let undone = crate::tools::rewind_checkpoints(&ctx, 99).unwrap();
        assert!(ws.join("src/google/chrome/tab.js").exists() && ws.join(".env").exists());
        assert_eq!(undone.lost().len(), 2, "{undone}");
        assert!(!copies(&ctx).iter().any(|text| text.contains("PRIVATE")));
    }

    // A large project on a slow disk: the time is over before anything is
    // read. What the command names is kept, the rest is said.
    #[tokio::test]
    async fn a_command_does_not_wait_for_a_slow_folder() {
        assert!(super::TIME <= Duration::from_secs(1));
        let (dir, ctx) = workspace();
        let ws = dir.path();
        for name in ["a.txt", "b.txt", "sub/c.txt"] {
            write(&ws.join(name), b"old\n");
        }
        TIME.set(Duration::ZERO);
        bash(&ctx, "rm a.txt; echo new > sub/c.txt; sh -c 'echo new > b.txt'").await;
        let undone = crate::tools::rewind_checkpoints(&ctx, 99).unwrap();
        assert_eq!((std::fs::read_to_string(ws.join("a.txt")).unwrap(), std::fs::read_to_string(ws.join("sub/c.txt")).unwrap()), ("old\n".into(), "old\n".into()));
        assert!(undone.lost().iter().any(|(_, why)| why.contains("within a second")), "{undone}");
        // With time again all of it is looked at.
        TIME.set(Duration::from_secs(30));
        ctx.state.checkpoints.lock().unwrap().clear();
        bash(&ctx, "sh -c 'echo newer > b.txt'").await;
        assert!(crate::tools::rewind_checkpoints(&ctx, 99).unwrap().lost().is_empty());
    }

    // Nothing holds on to a large file that is not part of an undo.
    #[tokio::test]
    async fn deleting_a_large_file_later_frees_its_room() {
        let (dir, ctx) = workspace();
        write(&dir.path().join("huge.bin"), &vec![9u8; 70 * 1024 * 1024]);
        bash(&ctx, "touch here.txt").await;
        std::fs::remove_file(dir.path().join("huge.bin")).unwrap();
        let links = std::fs::read_dir(super::links_dir(&ctx)).unwrap().flatten().filter(|e| e.metadata().unwrap().len() > 0).count();
        assert_eq!(links, 0);
    }
}
