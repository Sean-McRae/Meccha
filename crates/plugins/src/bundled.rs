//! Meccha's own plugins, as they were when this program was made.

use std::path::Path;

include!(concat!(env!("OUT_DIR"), "/bundled.rs"));

fn under<'a>(folder: &'a str) -> impl Iterator<Item = &'static (&'static str, &'static [u8])> + 'a {
    FILES.iter().filter(move |(name, _)| name.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/')))
}

/// What stands for a commit: it changes when a file does.
pub fn mark(folder: &str) -> Option<String> {
    let mut hash: u64 = 14695981039346656037;
    let mut any = false;
    for (name, bytes) in under(folder) {
        any = true;
        for b in name.as_bytes().iter().chain(*bytes) {
            hash = (hash ^ u64::from(*b)).wrapping_mul(1099511628211);
        }
    }
    any.then(|| format!("{hash:016x}"))
}

/// Write the plugin in `folder` below `into`, at its place in the repository.
pub fn put(folder: &str, into: &Path) -> Result<(), String> {
    for (name, bytes) in under(folder) {
        let to = into.join(name);
        std::fs::create_dir_all(to.parent().unwrap_or(into)).and_then(|_| std::fs::write(&to, bytes)).map_err(|e| format!("Cannot write {}: {e}", to.display()))?;
    }
    Ok(())
}
