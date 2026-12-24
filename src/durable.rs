//! Crash-safe file primitives for the files Meccha keeps for days: configs,
//! ledgers, mission records, session logs and journals.
//!
//! - [`write_atomic`] replaces a file so that a crash, a power cut or a full
//!   disk leaves either the old bytes or the new ones, never a truncated mix,
//!   and two writers never share a temporary file.
//! - [`append_line`] appends one record as a single `write`, starting on a
//!   fresh line when an earlier writer died mid-line, so a torn record never
//!   swallows the next one.
//! - [`read_lines`] reads a line-oriented log as bytes, so one damaged line
//!   (a torn multi-byte character, a stray byte) costs that line only.
//!
//! Tests simulate a full disk with [`inject::fail_writes_under`].

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// A temporary name next to `path`, unique to this process and call: two
/// writers of the same file (threads or processes) never truncate each
/// other's half-written copy.
fn temp_path(path: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".{name}.{}.{n}.tmp", std::process::id()))
}

/// Write all of `bytes`, or fail. Under test, an injected failure writes
/// half and then fails, like a disk that filled up partway.
fn write_all_checked(file: &mut std::fs::File, path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(err) = inject::failure(path) {
        let _ = file.write_all(&bytes[..bytes.len() / 2]);
        return Err(err);
    }
    file.write_all(bytes)
}

/// Replace `path` with `bytes` atomically and durably: a unique temp file in
/// the same directory, flushed, renamed over the target, and the directory
/// flushed. On any error the target is untouched and the temp file removed.
/// `mode` sets the permissions from the first byte (a file holding an API
/// key is never briefly world-readable); `None` keeps the target's current
/// permissions, or the default for a new file.
pub fn write_atomic(path: &Path, bytes: &[u8], mode: Option<u32>) -> io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mode = mode.or_else(|| std::fs::metadata(path).ok().map(|m| m.permissions().mode() & 0o7777));
    let temp = temp_path(path);
    let result = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        if let Some(mode) = mode {
            options.mode(mode);
        }
        let mut file = options.open(&temp)?;
        if let Some(mode) = mode {
            // The umask may have narrowed the mode given at creation.
            file.set_permissions(std::fs::Permissions::from_mode(mode))?;
        }
        write_all_checked(&mut file, path, bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
        return result;
    }
    if let Ok(handle) = std::fs::File::open(dir) {
        let _ = handle.sync_all();
    }
    Ok(())
}

/// Whether the file's last byte is something other than a newline (a writer
/// died, or the disk filled, in the middle of a record).
fn ends_mid_line(file: &std::fs::File) -> io::Result<bool> {
    use std::os::unix::fs::FileExt as _;
    let len = file.metadata()?.len();
    if len == 0 {
        return Ok(false);
    }
    let mut last = [0u8; 1];
    file.read_at(&mut last, len - 1)?;
    Ok(last[0] != b'\n')
}

/// Append `line` (a newline is added) to `path` in one `write`, creating the
/// file and its directory as needed. When the file ends mid-line (a torn
/// record from a crash or a full disk), the record starts on a new line so
/// the torn bytes stay a line of their own that readers skip. `sync` flushes
/// the data to disk before returning.
pub fn append_line(path: &Path, line: &str, sync: bool) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let mut file = std::fs::OpenOptions::new().create(true).read(true).append(true).open(path)?;
    let mut record = Vec::with_capacity(line.len() + 2);
    if ends_mid_line(&file)? {
        record.push(b'\n');
    }
    record.extend_from_slice(line.trim_end_matches('\n').as_bytes());
    record.push(b'\n');
    write_all_checked(&mut file, path, &record)?;
    if sync {
        file.sync_data()?;
    }
    Ok(())
}

/// The non-empty lines of a line-oriented file, as bytes (a missing file has
/// none). Lines are split on `\n` with a trailing `\r` removed; nothing is
/// decoded, so invalid UTF-8 in one line cannot hide the others.
pub fn read_lines(path: &Path) -> Vec<Vec<u8>> {
    let Ok(bytes) = std::fs::read(path) else { return Vec::new() };
    bytes
        .split(|b| *b == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
        .filter(|line| line.iter().any(|b| !b.is_ascii_whitespace()))
        .map(<[u8]>::to_vec)
        .collect()
}

/// Every line of a JSONL file that parses as `T`; damaged lines are skipped.
pub fn read_jsonl<T: serde::de::DeserializeOwned>(path: &Path) -> Vec<T> {
    read_lines(path).iter().filter_map(|line| serde_json::from_slice(line).ok()).collect()
}

/// Failure injection for tests: writes under a directory fail as if the
/// disk were full. Scoped by path, so tests running in parallel in their own
/// temporary directories do not see each other's failures.
pub mod inject {
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    static FAILING: Mutex<Vec<(PathBuf, i32)>> = Mutex::new(Vec::new());
    /// Guards alive: the common case (none) costs one atomic load.
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);

    /// The injected error for a write to `path`, if any.
    pub(super) fn failure(path: &Path) -> Option<io::Error> {
        if ACTIVE.load(Ordering::SeqCst) == 0 {
            return None;
        }
        let failing = FAILING.lock().unwrap_or_else(|p| p.into_inner());
        failing.iter().find(|(dir, _)| path.starts_with(dir)).map(|(_, errno)| io::Error::from_raw_os_error(*errno))
    }

    /// While the guard lives, every durable write under `dir` writes half of
    /// its bytes and then fails with `ENOSPC`.
    pub fn fail_writes_under(dir: &Path) -> Guard {
        FAILING.lock().unwrap_or_else(|p| p.into_inner()).push((dir.to_path_buf(), libc::ENOSPC));
        ACTIVE.fetch_add(1, Ordering::SeqCst);
        Guard(dir.to_path_buf())
    }

    pub struct Guard(PathBuf);

    impl Drop for Guard {
        fn drop(&mut self) {
            FAILING.lock().unwrap_or_else(|p| p.into_inner()).retain(|(dir, _)| dir != &self.0);
            ACTIVE.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_atomic_write_that_fails_leaves_the_old_file_and_no_temp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        write_atomic(&path, b"{\"v\":1}", Some(0o600)).unwrap();
        {
            let _full = inject::fail_writes_under(dir.path());
            let err = write_atomic(&path, b"{\"v\":2,\"long\":\"................\"}", None).unwrap_err();
            assert_eq!(err.raw_os_error(), Some(libc::ENOSPC));
        }
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"v\":1}");
        let leftovers: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(leftovers.len(), 1, "{leftovers:?}");
        use std::os::unix::fs::PermissionsExt as _;
        write_atomic(&path, b"{\"v\":3}", None).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600, "permissions are kept");
    }

    #[test]
    fn concurrent_atomic_writers_never_publish_a_mixed_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("record.json");
        let writers: Vec<_> = (0..8)
            .map(|w| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for i in 0..50 {
                        let body = serde_json::json!({"writer": w, "i": i, "pad": "x".repeat(4096 * (w + 1))}).to_string();
                        write_atomic(&path, body.as_bytes(), None).unwrap();
                        let read: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                        assert!(read["writer"].is_u64());
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        let names: Vec<String> =
            std::fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["record.json".to_string()]);
    }

    #[test]
    fn a_torn_last_record_never_swallows_the_next_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.jsonl");
        append_line(&path, "{\"n\":1}", false).unwrap();
        {
            // The disk fills mid-record: half of it reaches the file.
            let _full = inject::fail_writes_under(dir.path());
            assert!(append_line(&path, "{\"n\":2,\"text\":\"ünïcödé\"}", true).is_err());
        }
        append_line(&path, "{\"n\":3}", true).unwrap();
        let records: Vec<serde_json::Value> = read_jsonl(&path);
        assert_eq!(records, vec![serde_json::json!({"n": 1}), serde_json::json!({"n": 3})]);
    }

    #[test]
    fn invalid_utf8_costs_one_line_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.jsonl");
        let mut bytes = b"{\"n\":1}\n{\"n\":\"\xC3".to_vec();
        bytes.extend_from_slice(b"\n{\"n\":3}\r\n\n");
        std::fs::write(&path, bytes).unwrap();
        let records: Vec<serde_json::Value> = read_jsonl(&path);
        assert_eq!(records, vec![serde_json::json!({"n": 1}), serde_json::json!({"n": 3})]);
    }

    #[test]
    fn concurrent_appenders_keep_every_record_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("board.jsonl");
        let writers: Vec<_> = (0..6)
            .map(|w| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for i in 0..200 {
                        let line = serde_json::json!({"w": w, "i": i, "pad": "y".repeat(300)}).to_string();
                        append_line(&path, &line, false).unwrap();
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        let records: Vec<serde_json::Value> = read_jsonl(&path);
        assert_eq!(records.len(), 6 * 200);
    }
}
