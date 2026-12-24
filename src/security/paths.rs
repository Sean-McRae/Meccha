//! Symlink-safe path resolution (V5) and private directories in shared
//! places such as `/tmp` (V12).
//!
//! Every permission decision about a file judges the path the write will
//! really reach. [`resolve_real`] follows every symlink on the way, the way
//! the kernel does, including links whose target does not exist yet (a
//! dangling `notes -> ~/.ssh/authorized_keys`) and a directory link with a
//! new file under it (`docs -> ~/.config/autostart` then `docs/x.desktop`),
//! and appends whatever does not exist lexically. `config::resolve_user_path`
//! calls it, so the file tools, the permission engine and the dialogs all
//! see the same real path.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// Most symlinks followed while resolving one path (Linux's `MAXSYMLINKS`).
const MAX_LINKS: usize = 40;

/// `path` (absolute and lexically normalized) with every symlink resolved,
/// including dangling ones; components that do not exist are appended as
/// written. Relative paths and resolution loops come back unchanged.
pub fn resolve_real(path: &Path) -> PathBuf {
    if !path.is_absolute() {
        return path.to_path_buf();
    }
    let mut pending: VecDeque<OsString> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(name) => Some(name.to_os_string()),
            Component::ParentDir => Some(OsString::from("..")),
            _ => None,
        })
        .collect();
    let mut out = PathBuf::from("/");
    let mut links = 0usize;
    let mut missing = false;
    while let Some(name) = pending.pop_front() {
        if name == ".." {
            out.pop();
            continue;
        }
        if name == "." {
            continue;
        }
        let next = out.join(&name);
        if missing {
            out = next;
            continue;
        }
        match std::fs::symlink_metadata(&next) {
            Ok(meta) if meta.file_type().is_symlink() => {
                links += 1;
                let Ok(target) = std::fs::read_link(&next) else { return path.to_path_buf() };
                if links > MAX_LINKS {
                    return path.to_path_buf();
                }
                if target.is_absolute() {
                    out = PathBuf::from("/");
                }
                let parts: Vec<OsString> = target
                    .components()
                    .filter_map(|c| match c {
                        Component::Normal(name) => Some(name.to_os_string()),
                        Component::ParentDir => Some(OsString::from("..")),
                        _ => None,
                    })
                    .collect();
                for part in parts.into_iter().rev() {
                    pending.push_front(part);
                }
            }
            Ok(_) => out = next,
            Err(_) => {
                // Nothing below a missing component exists either.
                missing = true;
                out = next;
            }
        }
    }
    out
}

/// A directory private to this user at `parent/leaf`, made safely in a
/// directory other users can write to (`/tmp`): the parent must be a real
/// directory (not a symlink) this user owns, and is made `0700`; the leaf
/// is created with `mkdir` (never through a link) or, when it already
/// exists, must also be a real directory this user owns. When `parent` is
/// unusable (another user made it first), a fresh randomly named sibling is
/// used instead. `None` only when nothing safe could be made.
#[cfg(unix)]
pub fn private_dir(parent: &Path, leaf: &str) -> Option<PathBuf> {
    let parent = match ensure_private(parent) {
        Some(dir) => dir,
        None => {
            // Someone else owns the usual name: a fresh name they cannot
            // have predicted.
            let base = parent.file_name()?.to_string_lossy().to_string();
            let mut made = None;
            for _ in 0..8 {
                let candidate = parent.with_file_name(format!("{base}-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]));
                if mkdir_private(&candidate).is_ok() && is_private_dir(&candidate) {
                    made = Some(candidate);
                    break;
                }
            }
            made?
        }
    };
    let dir = parent.join(leaf);
    match mkdir_private(&dir) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(_) => return None,
    }
    is_private_dir(&dir).then_some(dir)
}

#[cfg(not(unix))]
pub fn private_dir(parent: &Path, leaf: &str) -> Option<PathBuf> {
    let dir = parent.join(leaf);
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

#[cfg(unix)]
fn mkdir_private(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new().mode(0o700).create(dir)
}

/// `dir` exists as a real directory owned by this user (made `0700` if it
/// was looser), creating it when missing.
#[cfg(unix)]
fn ensure_private(dir: &Path) -> Option<PathBuf> {
    match mkdir_private(dir) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if let Some(up) = dir.parent() {
                std::fs::create_dir_all(up).ok()?;
            }
            mkdir_private(dir).ok()?;
        }
        Err(_) => return None,
    }
    is_private_dir(dir).then(|| dir.to_path_buf())
}

/// A real directory (by `lstat`, so never a symlink) owned by this user,
/// tightened to `0700` when group or others had access.
#[cfg(unix)]
pub fn is_private_dir(dir: &Path) -> bool {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    let Ok(meta) = std::fs::symlink_metadata(dir) else { return false };
    // SAFETY: getuid has no failure mode.
    let uid = unsafe { libc::getuid() };
    if !meta.file_type().is_dir() || meta.uid() != uid {
        return false;
    }
    if meta.mode() & 0o077 != 0 && std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).is_err() {
        return false;
    }
    true
}

#[cfg(not(unix))]
pub fn is_private_dir(dir: &Path) -> bool {
    dir.is_dir()
}

/// Make `path` readable by this user only: `0700` for directories, `0600`
/// for files. Errors are ignored (the caller's write already happened).
pub fn make_private(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let Ok(meta) = std::fs::symlink_metadata(path) else { return };
        if meta.file_type().is_symlink() {
            return;
        }
        let mode = if meta.is_dir() { 0o700 } else { 0o600 };
        if meta.permissions().mode() & 0o777 != mode {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// One-time hygiene for Meccha's own state (V7): the config directory, the
/// session transcripts under `projects/` and the daemon's state become
/// readable by this user only. Runs at startup, records that it ran in
/// `<config>/security/.private`, and never touches `config.json`'s content.
pub fn migrate_private(config_dir: &Path) {
    let marker = config_dir.join("security").join(".private");
    if marker.exists() || !config_dir.is_dir() {
        return;
    }
    make_private(config_dir);
    for sub in ["projects", "daemon", "audit", "security", "agents", "skills", "commands"] {
        let root = config_dir.join(sub);
        if !root.exists() {
            continue;
        }
        for entry in walkdir::WalkDir::new(&root).follow_links(false).into_iter().filter_map(Result::ok) {
            make_private(entry.path());
        }
    }
    if std::fs::create_dir_all(marker.parent().unwrap_or(config_dir)).is_ok() {
        make_private(marker.parent().unwrap_or(config_dir));
        let _ = std::fs::write(&marker, chrono::Utc::now().to_rfc3339());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn v5_writes_through_a_symlinked_directory_resolve_to_the_real_place() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path().join("ws");
        let outside = root.path().join("outside");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink("../outside", ws.join("link")).unwrap();
        // A new file under a directory link lands outside.
        assert_eq!(resolve_real(&ws.join("link/new_file")), outside.join("new_file"));
        // A dangling link to a file that does not exist yet.
        std::os::unix::fs::symlink(outside.join("keys/authorized_keys"), ws.join("notes")).unwrap();
        assert_eq!(resolve_real(&ws.join("notes")), outside.join("keys/authorized_keys"));
        // Ordinary paths, existing or not, are unchanged.
        assert_eq!(resolve_real(&ws.join("src/a.rs")), ws.join("src/a.rs"));
        // A loop comes back as written.
        std::os::unix::fs::symlink(ws.join("loop"), ws.join("loop")).unwrap();
        assert_eq!(resolve_real(&ws.join("loop/x")), ws.join("loop/x"));
    }

    #[cfg(unix)]
    #[test]
    fn v12_a_scratch_parent_owned_by_someone_else_or_a_symlink_is_never_used() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        // A loose parent this user owns is tightened.
        let parent = root.path().join("meccha-me");
        std::fs::create_dir(&parent).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o777)).unwrap();
        let dir = private_dir(&parent, "s1").unwrap();
        assert_eq!(dir, parent.join("s1"));
        assert_eq!(std::fs::metadata(&parent).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        // Asking again gives the same directory back.
        assert_eq!(private_dir(&parent, "s1").unwrap(), dir);
        // A leaf swapped for a symlink is refused.
        let elsewhere = root.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, parent.join("s2")).unwrap();
        assert!(private_dir(&parent, "s2").is_none());
        // A parent that is a symlink is replaced by a fresh private sibling.
        let linked = root.path().join("meccha-linked");
        std::os::unix::fs::symlink(&elsewhere, &linked).unwrap();
        let fresh = private_dir(&linked, "s3").unwrap();
        assert!(fresh.starts_with(root.path()) && !fresh.starts_with(&elsewhere), "{}", fresh.display());
        assert!(is_private_dir(fresh.parent().unwrap()));
    }
}
