//! One session, more than one window: a terminal, the app, a script.
//!
//! Each may have it open. Only one works in it at a time: a turn holds
//! `<id>.working` beside the log, by a lock that the system lets go of
//! however the process ends. And whoever begins a turn first has what the
//! others added since: the log is only added to, so its length tells.
//!
//! Whoever has it open to work in shares a lock on `<id>.open` for all that
//! time, also when nothing is asked for hours. Deleting takes that lock alone.
//! The file stays there: it says that the lock can be relied on.

use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// How long each log was when this process last knew all that is in it.
static KNOWN: Mutex<BTreeMap<PathBuf, u64>> = Mutex::new(BTreeMap::new());
/// The logs this process works in.
static HERE: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(|p| p.into_inner())
}

fn length(log: &Path) -> u64 {
    std::fs::metadata(log).map_or(0, |meta| meta.len())
}

/// The log is about to be read, or was just made.
pub(super) fn reads(log: &Path) {
    let long = length(log);
    lock(&KNOWN).insert(log.to_path_buf(), long);
}

/// Add to the log. What this process adds is no news to it.
pub(super) fn adds(log: &Path, add: impl FnOnce() -> Result<()>) -> Result<()> {
    let mut known = lock(&KNOWN);
    let current = known.get(log).is_some_and(|&long| long == length(log));
    let added = add();
    if current {
        known.insert(log.to_path_buf(), length(log));
    }
    added
}

/// Has another process added to a log since this one read it?
pub(crate) fn went_on(log: &Path) -> bool {
    lock(&KNOWN).get(log).is_some_and(|&long| long != length(log))
}

fn mark(log: &Path) -> PathBuf {
    log.with_extension("working")
}

/// Whether trying a lock failed because someone else has it.
pub(crate) fn taken(err: &std::io::Error) -> bool {
    const LOCK_VIOLATION: i32 = 33;
    err.kind() == std::io::ErrorKind::WouldBlock || (cfg!(windows) && err.raw_os_error() == Some(LOCK_VIOLATION))
}

/// The lock, also when a list of the sessions holds it for the moment in
/// which it looks (`elsewhere`): only one that stays taken is at work.
fn lock_soon(file: &File) -> std::io::Result<()> {
    for _ in 0..20 {
        match meccha_sys::fs::try_lock(file) {
            Err(err) if taken(&err) => std::thread::sleep(std::time::Duration::from_millis(5)),
            done => return done,
        }
    }
    meccha_sys::fs::try_lock(file)
}

fn open_mark(log: &Path) -> PathBuf {
    log.with_extension("open")
}

/// This process has the session open, until the file is dropped. None where
/// the disk has no such lock: whoever wants to delete is told that.
pub(crate) fn open(log: &Path) -> Option<File> {
    let file = File::options().create(true).truncate(false).read(true).write(true).open(open_mark(log)).ok()?;
    // One that only looks has it for a moment.
    for _ in 0..20 {
        match meccha_sys::fs::try_share(&file) {
            Ok(()) => return Some(file),
            Err(err) if taken(&err) => std::thread::sleep(std::time::Duration::from_millis(5)),
            Err(_) => break,
        }
    }
    None
}

/// Whether a session is open somewhere.
pub(crate) enum Stands {
    Open,
    /// Nowhere, and it stays so as long as this is held.
    Closed(#[allow(dead_code)] File),
    /// Nobody can say, and why.
    Untold(&'static str),
}

pub(crate) fn stands(log: &Path) -> Stands {
    let file = match File::options().read(true).write(true).open(open_mark(log)) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Stands::Untold("it was last used with an earlier version of Meccha, which leaves no sign of that"),
        Err(_) => return Stands::Untold("the file that says so cannot be read"),
    };
    match lock_soon(&file) {
        Ok(()) => Stands::Closed(file),
        Err(err) if taken(&err) => Stands::Open,
        Err(_) => Stands::Untold("the disk it is on does not say so"),
    }
}

pub(super) fn forget(log: &Path) {
    let _ = std::fs::remove_file(open_mark(log));
}

/// Does another process work in this session now?
pub(crate) fn elsewhere(log: &Path) -> bool {
    let mark = mark(log);
    if !mark.exists() || lock(&HERE).contains(log) {
        return false;
    }
    let Ok(file) = File::options().write(true).open(&mark) else { return false };
    meccha_sys::fs::try_lock(&file).is_err_and(|err| taken(&err))
}

/// Does anybody work in this session now, this process too?
pub(crate) fn works(log: &Path) -> bool {
    lock(&HERE).contains(log) || elsewhere(log)
}

/// This process works in a session, until this is dropped.
pub(crate) struct Working {
    log: PathBuf,
    /// None where no lock could be had: that stands in nobody's way.
    file: Option<File>,
    /// A turn of this process holds it already.
    inner: bool,
}

impl Working {
    /// None when another process works in it.
    pub(crate) fn begin(log: &Path) -> Option<Self> {
        let log = log.to_path_buf();
        let mut here = lock(&HERE);
        if here.contains(&log) {
            return Some(Self { log, file: None, inner: true });
        }
        let file = File::options().create(true).truncate(false).write(true).open(mark(&log)).ok();
        let file = match file.map(|file| (lock_soon(&file), file)) {
            Some((Err(err), _)) if taken(&err) => return None,
            Some((Ok(()), file)) => Some(file),
            _ => None,
        };
        here.insert(log.clone());
        Some(Self { log, file, inner: false })
    }
}

/// The session, as soon as no other process works in it: for work that waits
/// for its turn, where a person would be told.
pub(crate) async fn when_free(log: &Path) -> Working {
    loop {
        if let Some(working) = Working::begin(log) {
            return working;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

impl Drop for Working {
    fn drop(&mut self) {
        if self.inner {
            return;
        }
        if self.file.is_some() {
            let _ = std::fs::remove_file(mark(&self.log));
        }
        self.file = None;
        lock(&HERE).remove(&self.log);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::Message;
    use crate::sessions::SessionStore;
    use std::io::Write as _;

    #[test]
    fn what_another_process_adds_is_news_and_what_this_one_adds_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SessionStore::create(dir.path(), "m", Some("held-news".into()), None, None).unwrap();
        store.append_message(&Message::user_text("one")).unwrap();
        assert!(!went_on(&store.path));
        let line = serde_json::json!({"type": "message", "message": Message::assistant_text("from elsewhere"), "timestamp": "t"});
        let mut log = File::options().append(true).open(&store.path).unwrap();
        writeln!(log, "{line}").unwrap();
        assert!(went_on(&store.path));
        // It stays news until it is read.
        store.append_message(&Message::user_text("two")).unwrap();
        assert!(went_on(&store.path));
        let (store, messages) = SessionStore::open(dir.path(), "held-news").unwrap();
        assert!(!went_on(&store.path));
        assert_eq!(messages.len(), 3);
    }

    #[test]
    fn a_log_nobody_opened_here_is_no_news() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!went_on(&dir.path().join("unknown.jsonl")));
        assert!(!elsewhere(&dir.path().join("unknown.jsonl")));
    }

    #[test]
    fn a_look_at_the_list_does_not_refuse_a_turn() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("s.jsonl");
        let look = File::options().create(true).truncate(false).write(true).open(mark(&log)).unwrap();
        meccha_sys::fs::try_lock(&look).unwrap();
        let looks = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(3));
            drop(look);
        });
        assert!(Working::begin(&log).is_some());
        looks.join().unwrap();
    }

    #[test]
    fn one_works_in_a_session_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("s.jsonl");
        {
            // Another open file has the lock, as another process would.
            let other = File::options().create(true).truncate(false).write(true).open(mark(&log)).unwrap();
            meccha_sys::fs::try_lock(&other).unwrap();
            assert!(elsewhere(&log));
            assert!(Working::begin(&log).is_none());
        }
        // A mark that a killed process left holds nobody up. A program that
        // another test starts just now has the lock until it has begun.
        let since = std::time::Instant::now();
        while elsewhere(&log) && since.elapsed().as_secs() < 10 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(mark(&log).exists() && !elsewhere(&log));
        let working = Working::begin(&log).unwrap();
        assert!(!elsewhere(&log), "it is this one");
        drop(Working::begin(&log).unwrap());
        assert!(mark(&log).exists(), "the outer turn goes on");
        drop(working);
        assert!(!mark(&log).exists());
    }
}
