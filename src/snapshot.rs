//! Workspace checkpoints for decisions made in the user's absence.
//!
//! A checkpoint is a commit in a shadow git repository kept in the session
//! directory (`<session>/snapshots.git`, its own index beside it), with the
//! workspace as its work tree. It covers every file the workspace's own
//! ignore rules do not exclude (tracked, untracked, and changes made by the
//! shell or subagents), works in projects that are not git repositories,
//! and never touches the project's own repository, index, refs or stash.
//! `.meccha/` (memory, registers, option worktrees) is left out, so a
//! rollback never erases the record of the decision it undoes.
//!
//! Restoring writes every file of the checkpoint back and removes files
//! created since (that the ignore rules do not exclude). Nested git
//! repositories inside the workspace are recorded as links only.

use anyhow::{anyhow, bail, Context as _, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

fn shadow_dir(session_dir: &Path) -> PathBuf {
    session_dir.join("snapshots.git")
}

fn index_file(session_dir: &Path) -> PathBuf {
    session_dir.join("snapshots.index")
}

fn git(session_dir: &Path, cwd: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .arg(format!("--git-dir={}", shadow_dir(session_dir).display()))
        .arg(format!("--work-tree={}", cwd.display()))
        .args(args)
        .current_dir(cwd)
        .env("GIT_INDEX_FILE", index_file(session_dir))
        .env("GIT_AUTHOR_NAME", "Meccha")
        .env("GIT_AUTHOR_EMAIL", "meccha@localhost")
        .env("GIT_COMMITTER_NAME", "Meccha")
        .env("GIT_COMMITTER_EMAIL", "meccha@localhost")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .context("running git (needed for checkpoints)")?;
    if !out.status.success() {
        bail!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

fn ensure(session_dir: &Path, cwd: &Path) -> Result<()> {
    let home = crate::config::home_dir();
    if cwd.parent().is_none() || cwd == home {
        bail!("not taken: the workspace is the home or root directory");
    }
    let dir = shadow_dir(session_dir);
    if !dir.join("HEAD").exists() {
        std::fs::create_dir_all(session_dir)?;
        let out = Command::new("git").args(["init", "-q", "--bare"]).arg(&dir).output().context("running git init")?;
        if !out.status.success() {
            bail!("git init failed: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        std::fs::create_dir_all(dir.join("info"))?;
        std::fs::write(dir.join("info").join("exclude"), if cfg!(test) { ".meccha/\n.meccha-test/\n.git\n" } else { ".meccha/\n.git\n" })?;
        git(session_dir, cwd, &["config", "core.autocrlf", "false"])?;
    }
    Ok(())
}

fn tracked(session_dir: &Path, cwd: &Path) -> Result<Vec<String>> {
    Ok(git(session_dir, cwd, &["ls-files", "-z"])?.split('\0').filter(|s| !s.is_empty()).map(str::to_string).collect())
}

/// Take a checkpoint of the workspace now; returns its commit id.
pub fn take(session_dir: &Path, cwd: &Path, label: &str) -> Result<String> {
    ensure(session_dir, cwd)?;
    git(session_dir, cwd, &["add", "-A", "--ignore-errors", "."])?;
    let tree = git(session_dir, cwd, &["write-tree"])?.trim().to_string();
    let commit = git(session_dir, cwd, &["commit-tree", &tree, "-m", label])?.trim().to_string();
    if commit.is_empty() {
        bail!("git commit-tree returned nothing");
    }
    let name: String = label.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).collect();
    git(session_dir, cwd, &["update-ref", &format!("refs/checkpoints/{name}"), &commit])?;
    Ok(commit)
}

/// What a restore changed.
#[derive(Debug, Default, PartialEq)]
pub struct Restored {
    pub written: usize,
    pub removed: Vec<String>,
}

impl Restored {
    pub fn summary(&self) -> String {
        let mut out = format!("{} file{} restored", self.written, if self.written == 1 { "" } else { "s" });
        if !self.removed.is_empty() {
            let shown: Vec<&str> = self.removed.iter().take(8).map(String::as_str).collect();
            out.push_str(&format!(
                ", {} created since removed ({}{})",
                self.removed.len(),
                shown.join(", "),
                if self.removed.len() > shown.len() { ", …" } else { "" }
            ));
        }
        out
    }
}

/// Put the workspace back exactly as checkpoint `commit` recorded it.
pub fn restore(session_dir: &Path, cwd: &Path, commit: &str) -> Result<Restored> {
    if !shadow_dir(session_dir).join("HEAD").exists() {
        return Err(anyhow!("no checkpoints exist for this session"));
    }
    git(session_dir, cwd, &["cat-file", "-e", &format!("{commit}^{{commit}}")]).map_err(|_| anyhow!("checkpoint {commit} was not found"))?;
    // What is there now, by the same rules the checkpoint used.
    git(session_dir, cwd, &["add", "-A", "--ignore-errors", "."])?;
    let now = tracked(session_dir, cwd)?;
    git(session_dir, cwd, &["read-tree", commit])?;
    let then = tracked(session_dir, cwd)?;
    git(session_dir, cwd, &["checkout-index", "-a", "-f"])?;
    let keep: std::collections::HashSet<&String> = then.iter().collect();
    let mut removed = Vec::new();
    for path in now.iter().filter(|p| !keep.contains(p)) {
        let full = cwd.join(path);
        if full.is_file() || full.is_symlink() {
            if std::fs::remove_file(&full).is_ok() {
                removed.push(path.clone());
            }
        }
    }
    Ok(Restored { written: then.len(), removed })
}

/// Checkpoints whose label starts with `prefix`, oldest first:
/// (label, commit).
pub fn list(session_dir: &Path, cwd: &Path, prefix: &str) -> Result<Vec<(String, String)>> {
    if !shadow_dir(session_dir).join("HEAD").exists() {
        return Ok(Vec::new());
    }
    let out = git(session_dir, cwd, &["for-each-ref", "--sort=committerdate", "--format=%(refname:strip=2) %(objectname)", "refs/checkpoints/"])?;
    Ok(out
        .lines()
        .filter_map(|l| l.split_once(' '))
        .filter(|(name, _)| name.starts_with(prefix))
        .map(|(name, commit)| (name.to_string(), commit.to_string()))
        .collect())
}

/// How the workspace now differs from checkpoint `commit`: `git diff
/// --name-status` lines, or the full diff of `path` when given.
pub fn changes_since(session_dir: &Path, cwd: &Path, commit: &str, path: Option<&str>) -> Result<String> {
    if !shadow_dir(session_dir).join("HEAD").exists() {
        return Err(anyhow!("no checkpoints exist for this session"));
    }
    git(session_dir, cwd, &["add", "-A", "--ignore-errors", "."])?;
    match path {
        Some(path) => git(session_dir, cwd, &["diff", "--cached", "--no-color", commit, "--", path]),
        None => git(session_dir, cwd, &["diff", "--cached", "--no-color", "--name-status", commit]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_checkpoint_restores_edits_deletions_and_new_files_without_touching_the_repo() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        let session = dir.path().join("session");
        std::fs::create_dir_all(work.join("src")).unwrap();
        std::fs::write(work.join("src/a.rs"), "one").unwrap();
        std::fs::write(work.join("keep.txt"), "keep").unwrap();
        std::fs::write(work.join(".gitignore"), "target/\n").unwrap();
        std::fs::create_dir_all(work.join("target")).unwrap();
        std::fs::write(work.join("target/big.bin"), "built").unwrap();
        std::fs::create_dir_all(work.join(".meccha/memory")).unwrap();
        let commit = take(&session, &work, "D1").unwrap();
        assert_eq!(commit.len(), 40);
        // Work after the checkpoint.
        std::fs::write(work.join("src/a.rs"), "two").unwrap();
        std::fs::remove_file(work.join("keep.txt")).unwrap();
        std::fs::write(work.join("src/new.rs"), "new").unwrap();
        std::fs::write(work.join("target/other.bin"), "built later").unwrap();
        std::fs::write(work.join(".meccha/memory/decision.md"), "D1 record").unwrap();
        let restored = restore(&session, &work, &commit).unwrap();
        assert_eq!(std::fs::read_to_string(work.join("src/a.rs")).unwrap(), "one");
        assert_eq!(std::fs::read_to_string(work.join("keep.txt")).unwrap(), "keep");
        assert!(!work.join("src/new.rs").exists());
        assert_eq!(restored.removed, vec!["src/new.rs".to_string()]);
        // Ignored build output and Meccha's own records stay.
        assert!(work.join("target/other.bin").exists());
        assert!(work.join(".meccha/memory/decision.md").exists());
        // The workspace is not a git repository and did not become one.
        assert!(!work.join(".git").exists());
        assert!(restore(&session, &work, "0000000000000000000000000000000000000000").is_err());
    }
}
