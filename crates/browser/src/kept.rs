//! The profile kept between sessions, so that a site the person logged in to
//! still knows them the next time.
//!
//! Only a program with a person at it asks for this ([`keep_logins_in`]);
//! without it, and wherever the kept profile is not to be had, a launch
//! without a profile of its own gets a temporary one. It lies in a folder
//! only the user can read, and one program at a time has it: Chrome cannot
//! share a profile, and a second session is better off with an empty one
//! than with none.

use crate::launch::{create_private_dir, profile_in_use};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Where to keep it, when it is to be kept.
static KEEP: Mutex<Option<PathBuf>> = Mutex::new(None);
/// The lock this process has on it, until it ends.
static HELD: Mutex<Option<(PathBuf, File)>> = Mutex::new(None);

/// From the next launch on keep the profile under `dir`, or keep nothing.
pub fn keep_logins_in(dir: Option<PathBuf>) {
    *KEEP.lock().unwrap_or_else(|p| p.into_inner()) = dir;
}

/// Where logins are kept, when they are.
pub fn logins_kept_in() -> Option<PathBuf> {
    KEEP.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

/// The kept profile for a launch now; `None` when nothing is to be kept, or
/// another program has it.
pub(crate) fn profile() -> Option<PathBuf> {
    take(&logins_kept_in()?).ok()
}

/// The profile under `dir`, held for this process.
fn take(dir: &Path) -> Result<PathBuf, String> {
    let profile = dir.join("profile");
    let mut held = HELD.lock().unwrap_or_else(|p| p.into_inner());
    if held.as_ref().is_none_or(|(of, _)| of != dir) {
        let failed = |e: std::io::Error| format!("{}: {e}", dir.display());
        create_private_dir(dir).map_err(failed)?;
        only_ours(dir).map_err(failed)?;
        let lock = File::options().create(true).truncate(false).write(true).open(dir.join("in-use")).map_err(failed)?;
        lock.try_lock().map_err(|_| "another Meccha has it open".to_string())?;
        *held = Some((dir.to_path_buf(), lock));
    }
    if let Some(pid) = profile_in_use(&profile) {
        return Err(format!("a Chrome has it open (pid {pid})"));
    }
    create_private_dir(&profile).map_err(|e| format!("{}: {e}", profile.display()))?;
    Ok(profile)
}

#[cfg(unix)]
fn only_ours(dir: &Path) -> std::io::Result<()> {
    std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))
}

#[cfg(not(unix))]
fn only_ours(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Delete everything kept under `dir`: cookies, logins, site data, history.
/// `Ok(false)` when there was nothing. The browser on it must be closed.
pub fn forget_logins(dir: &Path) -> Result<bool, String> {
    if !dir.join("profile").exists() {
        return Ok(false);
    }
    let profile = take(dir)?;
    std::fs::remove_dir_all(&profile).map_err(|e| format!("{}: {e}", profile.display()))?;
    Ok(true)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::launch::{prepare_profile, ProfileMode};
    use std::os::unix::fs::PermissionsExt;

    /// One test: what it is about is one per process.
    #[test]
    fn logins_are_kept_for_one_session_at_a_time_where_only_the_user_can_read() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("browser");

        // Nobody asked for it: a profile of its own, gone afterwards.
        let own = prepare_profile(&ProfileMode::Temporary, false).unwrap();
        assert!(own.owned && !dir.exists());
        std::fs::remove_dir_all(own.path).unwrap();

        // Folders others could read are closed to them.
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, PermissionsExt::from_mode(0o755)).unwrap();
        keep_logins_in(Some(dir.clone()));
        let kept = prepare_profile(&ProfileMode::Temporary, false).unwrap();
        assert!(!kept.owned && kept.path == dir.join("profile"));
        for d in [&dir, &kept.path] {
            assert_eq!(std::fs::metadata(d).unwrap().permissions().mode() & 0o777, 0o700, "{}", d.display());
        }
        std::fs::write(kept.path.join("Cookies"), "session").unwrap();

        // A browser that is to be signed in nowhere does not get it.
        let fresh = prepare_profile(&ProfileMode::Fresh, false).unwrap();
        assert!(fresh.owned && !fresh.path.join("Cookies").exists());
        std::fs::remove_dir_all(fresh.path).unwrap();

        // The next browser of this session finds it again.
        let again = prepare_profile(&ProfileMode::Temporary, false).unwrap();
        assert_eq!(std::fs::read_to_string(again.path.join("Cookies")).unwrap(), "session");

        // Another session has it: this one gets a temporary profile, and
        // cannot delete it either.
        let theirs = root.path().join("theirs");
        create_private_dir(&theirs.join("profile")).unwrap();
        let lock = File::create(theirs.join("in-use")).unwrap();
        lock.try_lock().unwrap();
        keep_logins_in(Some(theirs.clone()));
        let second = prepare_profile(&ProfileMode::Temporary, false).unwrap();
        assert!(second.owned && !second.path.starts_with(&theirs));
        std::fs::remove_dir_all(second.path).unwrap();
        assert!(forget_logins(&theirs).unwrap_err().contains("another Meccha"));
        assert!(theirs.join("profile").exists());
        drop(lock);

        // A throw-away profile on request, with the kept one left alone.
        keep_logins_in(None);
        let private = prepare_profile(&ProfileMode::Temporary, false).unwrap();
        assert!(private.owned && kept.path.join("Cookies").exists());
        std::fs::remove_dir_all(private.path).unwrap();

        assert_eq!(forget_logins(&dir), Ok(true));
        assert!(!kept.path.exists());
        assert_eq!(forget_logins(&dir), Ok(false));
    }
}
