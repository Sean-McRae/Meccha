//! Old copies for undoing. Before a command Meccha copies what it may change
//! (`security/rewind.rs`), into the session's folder or a helper's below it.
//! Most of these belong to no change afterwards, and up to version 0.24 a
//! command in the home folder left thousands, some of them of private files.
//!
//! What can go: copies that no checkpoint of any session names, and copies of
//! keys, passwords and browser data (their checkpoint stays and says that it
//! cannot be brought back). Chats, helpers' transcripts and every other undo
//! stay. A session some program has open is left alone, and so is a project
//! with a list of checkpoints that cannot be read. Nothing goes without the
//! person's yes (`/tidy`).

use crate::tools::Checkpoint;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::Mutex;
use std::time::Duration;

/// Held by the program that has the session open.
const LOCK: &str = "undo.lock";
/// A session from before there was a lock counts as open for this long.
const QUIET: Duration = Duration::from_secs(24 * 3600);
/// Less than this is not worth a line, unless private files are among it.
const WORTH: u64 = 20_000_000;

/// What can go, or went.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sum {
    pub files: usize,
    pub bytes: u64,
    /// How many of them are known to be of private places.
    pub private: usize,
    /// Sessions with copies that are open and were left out.
    pub open: usize,
}

/// The folder of the whole session that `dir`, a helper's perhaps, is in.
fn session_of(dir: &Path) -> &Path {
    dir.ancestors().filter(|d| d.extension().is_some_and(|e| e == "files")).last().unwrap_or(dir)
}

fn lock_file(session: &Path) -> std::io::Result<File> {
    std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(session.join(LOCK))
}

/// Takes the lock, looking up to `times` times. A program that this one just
/// starts holds a copy of the lock too, until its own code runs.
fn take(file: &File, times: u32) -> bool {
    (0..times).any(|n| {
        if n > 0 {
            std::thread::sleep(Duration::from_millis(10));
        }
        meccha_sys::fs::try_lock(file).is_ok()
    })
}

/// This program works with the copies in `dir` from now until it ends.
pub fn hold(dir: &Path) {
    static HELD: Mutex<Option<HashMap<PathBuf, Option<File>>>> = Mutex::new(None);
    let session = session_of(dir);
    let mut held = HELD.lock().unwrap_or_else(|p| p.into_inner());
    let held = held.get_or_insert_with(HashMap::new);
    if held.contains_key(session) {
        return;
    }
    let Ok(file) = lock_file(session) else { return };
    // A cleaning holds it for moments only.
    if take(&file, 20) {
        held.insert(session.to_path_buf(), Some(file));
        return;
    }
    // Another program has the same session open: this one follows it.
    held.insert(session.to_path_buf(), None);
    std::thread::spawn(move || {
        if meccha_sys::fs::lock(&file).is_ok() {
            loop {
                std::thread::park();
            }
        }
    });
}

/// Has a program this session open, as far as its lock tells?
pub(crate) fn held(session: &Path) -> bool {
    std::fs::OpenOptions::new().read(true).write(true).open(session.join(LOCK)).is_ok_and(|file| !take(&file, 5))
}

fn is_open(session: &Path) -> bool {
    if matches!(crate::sessions::held::stands(&session.with_extension("jsonl")), crate::sessions::held::Stands::Open) {
        return true;
    }
    match std::fs::OpenOptions::new().read(true).write(true).open(session.join(LOCK)) {
        Ok(file) => !take(&file, 5),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let places = [session.with_extension("jsonl"), session.to_path_buf(), session.join("subagents"), session.join("rewind"), session.join("rewind/blobs"), session.join("checkpoints")];
            places.iter().filter_map(|p| std::fs::metadata(p).ok()?.modified().ok()).any(|t| t.elapsed().map_or(true, |age| age < QUIET))
        }
        Err(_) => true,
    }
}

fn folders(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect()
}

/// A session's folder and those of its helpers, and theirs.
pub(crate) fn with_helpers(session: &Path) -> Vec<PathBuf> {
    let mut out = vec![session.to_path_buf()];
    let mut at = 0;
    while at < out.len() {
        let below = folders(&out[at].join("subagents"));
        out.extend(below);
        at += 1;
    }
    out
}

/// The changes a folder has a list of. `None`: there is one, and it cannot
/// be read.
fn changes(dir: &Path) -> Option<Vec<Checkpoint>> {
    match std::fs::read(index_of(dir)) {
        Ok(bytes) => serde_json::from_slice(&bytes).ok(),
        Err(err) => (err.kind() == std::io::ErrorKind::NotFound).then(Vec::new),
    }
}

fn index_of(dir: &Path) -> PathBuf {
    dir.join("checkpoints").join("index.json")
}

fn is_private(change: &Checkpoint) -> bool {
    change.backup.is_some() && crate::security::egress::private_place(&change.path.to_string_lossy())
}

/// The copies kept for commands.
fn copies(dir: &Path) -> Vec<PathBuf> {
    let kept = |d: &PathBuf| d.file_name().is_some_and(|n| n == "blobs" || n.to_string_lossy().starts_with("links-"));
    let files = |d: PathBuf| std::fs::read_dir(d).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_file())).map(|e| e.path());
    folders(&dir.join("rewind")).into_iter().filter(kept).flat_map(files).collect()
}

/// By name alone, which is a content's or a random one: a folder that moved
/// or is spelled in another way still counts.
fn names(changes: &[Checkpoint]) -> impl Iterator<Item = OsString> + '_ {
    changes.iter().filter_map(|c| c.backup.as_ref()?.file_name().map(OsString::from))
}

/// What could go of the sessions below `projects`. Changes nothing.
pub fn look(projects: &Path) -> Sum {
    go(projects, false)
}

/// Delete it, after the person's yes. Looks again first.
pub fn free(projects: &Path) -> Sum {
    go(projects, true)
}

fn go(projects: &Path, delete: bool) -> Sum {
    let mut sum = Sum::default();
    // A copy may be named by another session than the one that made it.
    let mut needed: HashSet<OsString> = HashSet::new();
    let mut sessions: Vec<PathBuf> = Vec::new();
    for project in folders(projects) {
        let mut readable = true;
        let mut here = Vec::new();
        for session in folders(&project).into_iter().filter(|d| d.extension().is_some_and(|e| e == "files")) {
            let dirs = with_helpers(&session);
            let open = is_open(&session);
            for dir in &dirs {
                match changes(dir) {
                    Some(mut list) => {
                        list.retain(|c| open || !is_private(c));
                        needed.extend(names(&list));
                    }
                    None => readable = false,
                }
            }
            if !open {
                here.push(session);
            } else if dirs.iter().any(|d| !copies(d).is_empty()) {
                sum.open += 1;
            }
        }
        if readable {
            sessions.extend(here);
        }
    }
    for session in sessions {
        // Nobody opens it while its copies go.
        let _lock = if delete {
            match lock_file(&session) {
                Ok(file) if take(&file, 5) => Some(file),
                _ => continue,
            }
        } else {
            None
        };
        let dirs = with_helpers(&session);
        let Some(lists) = dirs.iter().map(|dir| changes(dir)).collect::<Option<Vec<_>>>() else { continue };
        let mut gone: HashSet<PathBuf> = HashSet::new();
        let mut written = true;
        for (dir, mut list) in dirs.iter().zip(lists) {
            let mut private: Vec<PathBuf> = Vec::new();
            for change in list.iter_mut().filter(|c| is_private(c)) {
                private.extend(change.backup.take());
                change.lost = Some("it holds keys, passwords or a browser's data, and the copy of it was deleted".into());
            }
            needed.extend(names(&list));
            if private.is_empty() {
                continue;
            }
            // The list first: it never names what is gone.
            if delete && !serde_json::to_vec(&list).is_ok_and(|text| crate::durable::write_atomic(&index_of(dir), &text, Some(0o600)).is_ok()) {
                written = false;
                break;
            }
            for copy in private.into_iter().filter(|c| c.starts_with(&session) && c.is_file()) {
                sum.private += usize::from(gone.insert(copy));
            }
        }
        if !written {
            continue;
        }
        gone.extend(dirs.iter().flat_map(|dir| copies(dir)));
        for copy in gone.iter().filter(|c| c.file_name().is_some_and(|n| !needed.contains(n))) {
            let bytes = crate::security::rewind::frees(copy);
            if !delete || std::fs::remove_file(copy).is_ok() {
                sum.files += 1;
                sum.bytes += bytes;
            }
        }
    }
    sum
}

impl Sum {
    pub fn size(&self) -> String {
        crate::security::rewind::size(self.bytes)
    }

    /// The one line said about them.
    fn line(&self) -> Option<String> {
        let private = match self.private {
            0 => String::new(),
            _ => ", some of them of keys, passwords or browser data".to_string(),
        };
        (self.bytes >= WORTH || self.private > 0).then(|| format!("Meccha keeps {} of old copies for undoing that no session needs any more{private} · /tidy says more and asks before it deletes them", self.size()))
    }

    /// The question before they go.
    pub fn question(&self) -> serde_json::Value {
        let private = match self.private {
            0 => String::new(),
            1 => " One is of keys, passwords or browser data, which Meccha no longer copies; that one change can then not be undone.".to_string(),
            n => format!(" {n} are of keys, passwords or browser data, which Meccha no longer copies; those changes can then not be undone."),
        };
        let one = self.files == 1;
        let text = format!(
            "Before a command Meccha copies files, so that you can undo it. {} such cop{} ({}) {} not needed for that any more.{private} Your own files, your chats and every other undo stay as they are. Delete {}? This cannot be taken back.",
            self.files, if one { "y" } else { "ies" }, self.size(), if one { "is" } else { "are" }, if one { "it" } else { "them" }
        );
        serde_json::json!([{"header": "Old copies", "question": text, "options": [
            {"label": "Leave them", "description": "Nothing is deleted, and Meccha does not bring it up again.", "closes": true},
            {"label": YES, "description": format!("Frees {}.", self.size())}
        ]}])
    }
}

/// The answer that lets them go.
pub const YES: &str = "Delete them";

fn told(state_dir: &Path) -> PathBuf {
    state_dir.join("old-copies-told")
}

/// Look beside the work whether there is something to say, unless it was
/// said before.
pub fn look_beside(state_dir: PathBuf, projects: PathBuf) -> Receiver<String> {
    let (tell, line) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if !told(&state_dir).exists() {
            if let Some(text) = look(&projects).line() {
                let _ = tell.send(text);
            }
        }
    });
    line
}

/// Whether this program is the one to say it: once for good.
pub fn say_once(state_dir: &Path) -> bool {
    let _ = std::fs::create_dir_all(state_dir);
    std::fs::OpenOptions::new().write(true).create_new(true).open(told(state_dir)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn list(dir: &Path, changes: &[(&str, &Path)]) {
        let changes: Vec<Checkpoint> = changes.iter().map(|(path, copy)| Checkpoint { path: path.into(), backup: Some(copy.to_path_buf()), existed: true, ..Default::default() }).collect();
        write(&index_of(dir), &serde_json::to_string(&changes).unwrap());
    }

    /// Closed: some program had it open once, and none has now.
    fn closed(session: &Path) {
        write(&session.join(LOCK), "");
    }

    #[test]
    fn only_copies_nothing_names_go_and_those_of_private_files() {
        let root = tempfile::tempdir().unwrap();
        let session = root.path().join("-home-a/one.files");
        let helper = session.join("subagents/one-sub-1");
        let nested = helper.join("subagents/one-sub-1-sub-2");
        let other = root.path().join("-home-a-shop/two.files");
        write(&session.with_extension("jsonl"), "the chat");
        write(&helper.join("transcript.jsonl"), "what the helper did");
        for (dir, name) in [(&session, "needed"), (&session, "old"), (&helper, "by-parent"), (&helper, "by-other"), (&helper, "key"), (&nested, "old2")] {
            write(&dir.join("rewind/blobs").join(name), "0123456789");
        }
        write(&session.join("rewind/links-one/7-8-9-10"), "0123456789");
        write(&session.join("checkpoints/checkpoint-1.bak"), "an edit's own copy");
        // A helper's changes stand in its parent's list, and a session may
        // name what another one copied.
        list(&session, &[("/home/a/a.txt", &session.join("rewind/blobs/needed")), ("/home/a/b.txt", &helper.join("rewind/blobs/by-parent")), ("/home/a/.ssh/id_rsa", &helper.join("rewind/blobs/key"))]);
        list(&other, &[("/home/a/c.txt", &helper.join("rewind/blobs/by-other"))]);
        closed(&session);
        closed(&other);
        let found = look(root.path());
        assert_eq!(found, Sum { files: 4, bytes: 40, private: 1, open: 0 });
        assert!(session.join("rewind/blobs/old").exists(), "a look changes nothing");
        assert_eq!(free(root.path()), found);
        for gone in [session.join("rewind/blobs/old"), helper.join("rewind/blobs/key"), nested.join("rewind/blobs/old2"), session.join("rewind/links-one/7-8-9-10")] {
            assert!(!gone.exists(), "{}", gone.display());
        }
        for stays in [session.join("rewind/blobs/needed"), helper.join("rewind/blobs/by-parent"), helper.join("rewind/blobs/by-other"), session.join("checkpoints/checkpoint-1.bak"), session.with_extension("jsonl"), helper.join("transcript.jsonl")] {
            assert!(stays.exists(), "{}", stays.display());
        }
        let left = changes(&session).unwrap();
        assert!(left.len() == 3 && left[0].backup.is_some() && left[1].backup.is_some());
        assert!(left[2].backup.is_none() && left[2].lost.as_ref().unwrap().contains("was deleted"));
        assert_eq!(free(root.path()), Sum::default(), "nothing is left to do");
    }

    #[test]
    fn an_open_session_and_an_unreadable_list_are_left_alone() {
        let root = tempfile::tempdir().unwrap();
        let sessions = ["-a/open.files", "-b/new.files", "-c/broken.files", "-c/beside.files"].map(|s| root.path().join(s));
        for session in &sessions {
            write(&session.join("subagents/h/rewind/blobs/old"), "x");
        }
        // Held through a helper's folder, as a helper's command does it.
        hold(&sessions[0].join("subagents/h"));
        // Written to a moment ago, by a program that knew no lock.
        assert!(!sessions[1].join(LOCK).exists());
        write(&index_of(&sessions[2]), "{ half a li");
        closed(&sessions[2]);
        closed(&sessions[3]);
        assert_eq!(free(root.path()), Sum { open: 2, ..Sum::default() });
        assert!(sessions.iter().all(|s| s.join("subagents/h/rewind/blobs/old").exists()));
    }

    #[test]
    fn it_is_said_once_and_only_when_it_is_worth_it() {
        let state = tempfile::tempdir().unwrap();
        let sum = |bytes, private| Sum { files: 3, bytes, private, open: 0 };
        assert!(sum(1_000, 0).line().is_none());
        assert!(sum(1_000, 1).line().unwrap().contains("keys"));
        assert!(sum(1_300_000_000, 0).line().unwrap().starts_with("Meccha keeps 1.3 GB of old copies"));
        assert!(say_once(state.path()) && !say_once(state.path()));
        let asked = sum(1_300_000_000, 2).question();
        assert_eq!((asked[0]["options"][0]["closes"].as_bool(), asked[0]["options"][1]["label"].as_str()), (Some(true), Some(YES)));
    }
}
