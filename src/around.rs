//! Meccha's own looks through the folder it works in: what a command made,
//! what changed since an answer, what kinds of files there are. Nobody asked
//! for them, so they never cost the person time, and all keep to one rule:
//!
//! - The home folder, and what lies above it, is no project. Everything the
//!   person owns is below it and every program writes there, so what lies
//!   deeper says nothing about the work: only its first level is looked at.
//! - A look ends after a second, however large the folder or slow the disk.
//!
//! What the agent looks for with its own tools is its own decision and not
//! held to this.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Longest one look takes.
pub const LONGEST: Duration = Duration::from_secs(1);

/// Keep `walk` through `folder` to what is the work's.
pub fn keep_to_work(folder: &Path, walk: &mut ignore::WalkBuilder) {
    if crate::config::is_home_or_above(folder) {
        walk.max_depth(Some(1));
    }
}

/// What lies in `folder`, at most `most` entries down to `depth`, hidden and
/// ignored files left out.
pub fn look(folder: &Path, depth: usize, most: usize) -> impl Iterator<Item = ignore::DirEntry> {
    let mut walk = ignore::WalkBuilder::new(folder);
    walk.max_depth(Some(depth));
    keep_to_work(folder, &mut walk);
    let until = Instant::now() + LONGEST;
    walk.build().take_while(move |_| Instant::now() < until).flatten().take(most)
}

/// The project that `files` belong to, for work begun in the home folder:
/// the nearest folder around the first of them that is marked as one, else
/// the folder it lies in. Otherwise the working folder.
pub fn project(cwd: &Path, files: &[PathBuf]) -> PathBuf {
    const MARKS: &[&str] = &[".git", "Cargo.toml", "package.json", "pyproject.toml", "setup.py", "go.mod", "Gemfile", "pom.xml", "build.gradle", "Makefile", "CMakeLists.txt", "MECCHA.md", "AGENTS.md"];
    let home = crate::config::is_home_or_above;
    let Some(folder) = files.first().filter(|_| home(cwd)).and_then(|f| f.parent()) else { return cwd.to_path_buf() };
    let marked = folder.ancestors().take_while(|d| !home(d)).find(|d| MARKS.iter().any(|m| d.join(m).exists()));
    marked.unwrap_or(folder).to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_home_is_looked_at_on_its_first_level_and_a_project_whole() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["note.txt", "work/shop/package.json", "work/shop/src/cart.js", "loose/a.py"] {
            std::fs::create_dir_all(dir.path().join(file).parent().unwrap()).unwrap();
            std::fs::write(dir.path().join(file), "x").unwrap();
        }
        let files = |folder: &Path| look(folder, 6, 5_000).filter(|e| e.file_type().is_some_and(|t| t.is_file())).count();
        let cart = dir.path().join("work/shop/src/cart.js");
        assert_eq!((files(dir.path()), project(dir.path(), &[cart.clone()])), (4, dir.path().to_path_buf()));
        crate::config::stands_for_home(dir.path());
        assert_eq!((files(dir.path()), files(&dir.path().join("work"))), (1, 2));
        assert_eq!(project(dir.path(), &[cart]), dir.path().join("work/shop"));
        assert_eq!(project(dir.path(), &[dir.path().join("loose/a.py")]), dir.path().join("loose"));
        assert_eq!(project(dir.path(), &[]), dir.path());
    }
}
