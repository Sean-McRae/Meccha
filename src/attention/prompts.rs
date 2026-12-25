//! Permission dialogs open in a session, where `meccha inbox` in another
//! terminal can see them: one small file each while the dialog is open.

use super::Item;
use std::path::{Path, PathBuf};

fn dir() -> PathBuf {
    crate::config::config_dir().join("prompts")
}

/// The published prompt; its file goes when this drops.
pub(super) struct Published(PathBuf);

impl Drop for Published {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub(super) fn publish(item: &Item) -> Option<Published> {
    publish_in(&dir(), std::process::id(), item)
}

fn publish_in(dir: &Path, pid: u32, item: &Item) -> Option<Published> {
    std::fs::create_dir_all(dir).ok()?;
    crate::security::paths::make_private(dir);
    let path = dir.join(format!("{pid}-{}.json", item.id.replace(':', "-")));
    // The command is shown elsewhere as every list shows it: no secrets.
    let mut item = item.clone();
    item.title = crate::security::secrets::redact(&item.title).into_owned();
    item.detail = crate::security::secrets::redact(&item.detail).into_owned();
    std::fs::write(&path, serde_json::to_vec(&item).ok()?).ok()?;
    Some(Published(path))
}

/// The prompts open now in sessions of the project at `cwd`. One left by a
/// session that is gone is removed.
pub fn open_in(cwd: &Path) -> Vec<Item> {
    read_from(&dir(), cwd, |pid| pid > 0 && (unsafe { libc::kill(pid, 0) } == 0))
}

fn read_from(dir: &Path, cwd: &Path, alive: impl Fn(i32) -> bool) -> Vec<Item> {
    let project = crate::talk::store_for(cwd);
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(pid) = name.split('-').next().and_then(|p| p.parse::<i32>().ok()) else { continue };
        if !alive(pid) {
            let _ = std::fs::remove_file(entry.path());
            continue;
        }
        let item = std::fs::read(entry.path()).ok().and_then(|text| serde_json::from_slice::<Item>(&text).ok());
        out.extend(item.filter(|i| crate::talk::store_for(Path::new(&i.cwd)) == project).map(|mut i| {
            i.id = format!("{}:{pid}", i.id);
            i
        }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attention::Kind;

    #[test]
    fn an_open_prompt_is_seen_from_its_project_until_it_closes() {
        let dir = tempfile::tempdir().unwrap();
        let (here, there) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let item = Item { id: "perm:1".into(), kind: Kind::Permission, title: "Bash(cargo bench)".into(), cwd: here.path().display().to_string(), ..Default::default() };
        let published = publish_in(dir.path(), 77, &item).unwrap();
        let seen = read_from(dir.path(), here.path(), |_| true);
        assert_eq!(seen.len(), 1);
        assert_eq!((seen[0].kind, seen[0].title.as_str()), (Kind::Permission, "Bash(cargo bench)"));
        assert!(read_from(dir.path(), there.path(), |_| true).is_empty());
        drop(published);
        assert!(read_from(dir.path(), here.path(), |_| true).is_empty());
        // One left behind by a session that crashed.
        std::mem::forget(publish_in(dir.path(), 77, &item));
        assert!(read_from(dir.path(), here.path(), |_| false).is_empty());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
