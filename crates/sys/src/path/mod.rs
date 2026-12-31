//! Paths as people, shells and models write them, and as the system wants
//! them.

#[cfg(unix)]
#[path = "unix.rs"]
mod imp;
#[cfg(windows)]
#[path = "windows.rs"]
mod imp;

pub use imp::*;

use std::path::{Path, PathBuf};

/// The last part of a path written with either separator.
pub fn last_part(path: &str) -> &str {
    path.rsplit(is_separator).next().unwrap_or(path)
}

/// A path somebody wrote, in the one spelling this system compares and opens
/// files by; text that names no place by itself stays as it is.
pub fn spelled(raw: &str) -> String {
    if cfg!(windows) && is_rooted(raw) {
        return settled(native(raw)).to_string_lossy().into_owned();
    }
    raw.into()
}

/// The file that runs as `name`, looked up on `PATH` (or `name` itself when
/// it is a path).
pub fn find_program(name: &str) -> Option<PathBuf> {
    let endings = program_endings();
    let with_ending = |base: &Path| endings.iter().map(|ending| PathBuf::from(format!("{}{ending}", base.display()))).find(|p| is_program(p));
    if name.contains(is_separator) {
        return with_ending(Path::new(name));
    }
    find_program_in(name, &std::env::split_paths(&std::env::var_os("PATH")?).collect::<Vec<_>>())
}

/// [`find_program`] in these folders instead of `PATH`.
pub fn find_program_in(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let files: Vec<String> = program_endings().iter().map(|ending| format!("{name}{ending}")).collect();
    dirs.iter().filter(|dir| !dir.as_os_str().is_empty()).find_map(|dir| {
        let held = Held::of(dir);
        files.iter().filter(|file| held.may_hold(file)).map(|file| dir.join(file)).find(|p| is_program(p))
    })
}

/// The name to start a program by. Windows starts `npm.cmd` only when that
/// is what it is told.
pub fn to_start(name: &str) -> PathBuf {
    cfg!(windows).then(|| find_program(name)).flatten().unwrap_or_else(|| name.into())
}
