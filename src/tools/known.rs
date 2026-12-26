//! The files a session has read or written stay known to it over a restart,
//! as long as nobody changed them meanwhile: else a file it wrote itself is
//! refused to it, and is read and written whole once more.

use super::ToolContext;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const FILE: &str = "known_files.json";

/// When it was last written, and its size.
type Mark = (u64, u64);

fn mark(path: &Path) -> Option<Mark> {
    let meta = std::fs::metadata(path).ok()?;
    let at = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((at.as_nanos() as u64, meta.len()))
}

fn kept(ctx: &ToolContext) -> BTreeMap<PathBuf, Mark> {
    std::fs::read(ctx.session_dir.join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// After each step: what is known, as it stands on the disk now.
pub(crate) fn keep(ctx: &ToolContext) {
    if ctx.depth > 0 {
        return;
    }
    let known: Vec<PathBuf> = ctx.state.read_files.lock().unwrap().iter().cloned().collect();
    let before = kept(ctx);
    // What an earlier run knew and this one has not touched yet stays noted.
    let mut now = before.clone();
    now.extend(known.into_iter().filter_map(|path| { let mark = mark(&path)?; Some((path, mark)) }));
    if now != before {
        let _ = std::fs::create_dir_all(&ctx.session_dir).and_then(|_| std::fs::write(ctx.session_dir.join(FILE), serde_json::to_vec(&now).unwrap_or_default()));
    }
}

/// Whether this session knows what stands in `path`.
pub(crate) fn is(ctx: &ToolContext, path: &Path) -> bool {
    if ctx.state.read_files.lock().unwrap().contains(path) {
        return true;
    }
    let same = ctx.depth == 0 && mark(path).is_some_and(|now| kept(ctx).get(path) == Some(&now));
    if same {
        ctx.state.read_files.lock().unwrap().insert(path.to_path_buf());
    }
    same
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::fs_tools::write_file;
    use serde_json::json;

    /// A file the session wrote is written again after a restart without
    /// being read first, unless somebody changed it meanwhile.
    #[test]
    fn what_a_session_wrote_stays_known_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let session = || crate::tools::tests::test_context(dir.path());
        let write = |ctx: &ToolContext, text: &str| write_file(ctx, &json!({"file_path": "plan.txt", "content": text}));
        let first = session();
        assert!(!write(&first, "one").is_error);
        keep(&first);
        let second = ToolContext { session_dir: first.session_dir.clone(), ..session() };
        assert!(!write(&second, "two, longer").is_error);
        keep(&second);
        std::fs::write(dir.path().join("plan.txt"), "somebody else wrote this").unwrap();
        let third = ToolContext { session_dir: first.session_dir.clone(), ..session() };
        assert!(write(&third, "three").output.contains("have not read it"));
    }

    /// Somebody else's change while the session still ran is one it did not
    /// see; its own later ones it did.
    #[test]
    fn a_change_the_session_did_not_see_is_not_known_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let session = || crate::tools::tests::test_context(dir.path());
        for (foreign, own, known) in [(true, false, false), (false, true, true), (true, true, false)] {
            let first = ToolContext { session_dir: dir.path().join(format!("s{foreign}{own}")), ..session() };
            let file = dir.path().join(format!("plan{foreign}{own}.txt"));
            assert!(!write_file(&first, &json!({"file_path": file, "content": "one"})).is_error);
            let edit = json!({"file_path": file, "old_string": "one", "new_string": "one and two"});
            if foreign {
                std::fs::write(&file, "somebody else wrote this one").unwrap();
            }
            if own {
                assert!(!crate::tools::fs_tools::edit_file(&first, &edit).is_error);
            }
            keep(&first);
            let second = ToolContext { session_dir: first.session_dir.clone(), ..session() };
            let told = write_file(&second, &json!({"file_path": file, "content": "three"})).output;
            assert_eq!(!told.contains("have not read it"), known, "{told}");
        }
    }
}
