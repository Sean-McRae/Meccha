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

pub use meccha_sys::fs::{is_private_dir, make_private};
use meccha_sys::fs::mkdir_private;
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
    meccha_sys::path::settled(follow_links(path))
}

fn follow_links(path: &Path) -> PathBuf {
    let mut pending: VecDeque<OsString> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(name) => Some(name.to_os_string()),
            Component::ParentDir => Some(OsString::from("..")),
            _ => None,
        })
        .collect();
    let mut out = root_of(path);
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
        if missing || meccha_sys::path::is_foreign(&next) {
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
                    out = root_of(&target);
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

/// `/`, or on Windows the drive or share a path starts from.
fn root_of(path: &Path) -> PathBuf {
    path.components().take_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir)).collect()
}

/// A directory private to this user at `parent/leaf`, made safely in a
/// directory other users can write to (`/tmp`): the parent must be a real
/// directory (not a symlink) this user owns, and is made `0700`; the leaf
/// is created with `mkdir` (never through a link) or, when it already
/// exists, must also be a real directory this user owns. When `parent` is
/// unusable (another user made it first), a fresh randomly named sibling is
/// used instead. `None` only when nothing safe could be made.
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

/// `dir` exists as a real directory owned by this user (made `0700` if it
/// was looser), creating it when missing.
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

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
