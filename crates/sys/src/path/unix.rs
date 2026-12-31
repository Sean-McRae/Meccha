use std::io;
use std::path::{Path, PathBuf};

/// The real path of something that exists: every link followed.
pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    std::fs::canonicalize(path)
}

/// A path as someone wrote it.
pub fn native(raw: &str) -> PathBuf {
    PathBuf::from(raw)
}

/// The spelling of a path that decides which file it is.
pub fn settled(path: PathBuf) -> PathBuf {
    path
}

/// A path as text that a shell command and a program both take.
pub fn shown(path: impl AsRef<Path>) -> String {
    path.as_ref().to_string_lossy().into_owned()
}

/// Whether text names a place by itself, not from the current folder.
pub fn is_rooted(text: &str) -> bool {
    text.starts_with('/')
}

pub fn is_separator(c: char) -> bool {
    c == '/'
}

/// Whether merely looking at a path would reach another computer.
pub fn is_foreign(_path: &Path) -> bool {
    false
}

/// Capital and small letters name the same file.
pub const ANY_CASE: bool = false;

/// Directories every program may write temporary files to.
pub fn temp_dirs() -> Vec<PathBuf> {
    vec![std::env::temp_dir(), PathBuf::from("/tmp")]
}

/// Endings a program's file can have.
pub fn program_endings() -> Vec<String> {
    vec![String::new()]
}

/// What a folder holds is asked of the files themselves: a look at one costs
/// next to nothing here.
pub(super) struct Held;

impl Held {
    pub(super) fn of(_dir: &Path) -> Held {
        Held
    }

    pub(super) fn may_hold(&self, _file: &str) -> bool {
        true
    }
}

pub(super) fn is_program(path: &Path) -> bool {
    crate::fs::is_executable(path)
}

/// Where the system keeps programs and what they read: not somewhere a
/// person's own files are.
pub fn program_dirs() -> Vec<PathBuf> {
    ["/usr", "/bin", "/opt", "/lib", "/dev", "/proc"].map(PathBuf::from).to_vec()
}
